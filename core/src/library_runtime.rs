use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::library_application::LibraryApplication;
use crate::work_wake::WorkWake;

pub type LibraryWorkerHandle = (&'static str, tokio::task::JoinHandle<()>);

pub fn start(
    application: Arc<LibraryApplication>,
    cancel: CancellationToken,
) -> Result<Vec<LibraryWorkerHandle>, String> {
    crate::library_subscription_state::recover(&application, &chrono::Utc::now().to_rfc3339())?;
    crate::library_ingest_runtime::recover(&application)?;
    crate::library_media_runtime::recover(&application)?;
    let wake = WorkWake::subscribe(&application);
    let mut workers = vec![
        (
            "library-publication",
            application.start_publication_worker(cancel.child_token()),
        ),
        (
            "library-ingest",
            start_ingest_worker(Arc::clone(&application), cancel.child_token(), wake.clone()),
        ),
        (
            "library-import-scan",
            start_import_scan_worker(Arc::clone(&application), cancel.child_token(), wake.clone()),
        ),
        (
            "library-watched-folders",
            start_watched_folder_worker(Arc::clone(&application), cancel.child_token()),
        ),
        (
            "library-fts",
            start_fts_worker(Arc::clone(&application), cancel.child_token(), wake.clone()),
        ),
        (
            "library-checkpoint",
            start_checkpoint_worker(Arc::clone(&application), cancel.child_token()),
        ),
        (
            "library-sync",
            start_sync_worker(Arc::clone(&application), cancel.child_token()),
        ),
        (
            "library-derivatives",
            start_derivative_worker(Arc::clone(&application), cancel.child_token(), wake.clone()),
        ),
        (
            "library-ai-tagging",
            start_ai_tag_worker(Arc::clone(&application), cancel.child_token(), wake.clone()),
        ),
    ];
    workers.extend(start_subscription_workers(
        Arc::clone(&application),
        cancel.child_token(),
        wake,
    ));
    Ok(workers)
}

pub fn start_tutorial(
    application: Arc<LibraryApplication>,
    cancel: CancellationToken,
    fixture_root: std::path::PathBuf,
) -> Result<Vec<LibraryWorkerHandle>, String> {
    crate::library_subscription_state::recover(&application, &chrono::Utc::now().to_rfc3339())?;
    crate::library_ingest_runtime::recover(&application)?;
    crate::library_media_runtime::recover(&application)?;
    let wake = WorkWake::subscribe(&application);
    let mut workers = vec![
        (
            "library-publication",
            application.start_publication_worker(cancel.child_token()),
        ),
        (
            "library-ingest",
            start_ingest_worker(Arc::clone(&application), cancel.child_token(), wake.clone()),
        ),
        (
            "library-import-scan",
            start_import_scan_worker(Arc::clone(&application), cancel.child_token(), wake.clone()),
        ),
        (
            "library-fts",
            start_fts_worker(Arc::clone(&application), cancel.child_token(), wake.clone()),
        ),
        (
            "library-derivatives",
            start_derivative_worker(Arc::clone(&application), cancel.child_token(), wake.clone()),
        ),
        (
            "library-ai-tagging",
            start_ai_tag_worker(Arc::clone(&application), cancel.child_token(), wake.clone()),
        ),
    ];
    let source_application = Arc::clone(&application);
    let source_cancel = cancel.child_token();
    workers.push((
        "library-tutorial-subscription",
        tokio::spawn(async move {
            let worker = crate::subscription_runtime::SubscriptionWorker::with_cancellation(
                &source_application,
                crate::tutorial_source::TutorialSourceRunner::new(fixture_root),
                source_cancel.clone(),
            );
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = source_cancel.cancelled() => return,
                    _ = interval.tick() => {
                        if let Err(error) = worker.tick(&chrono::Utc::now().to_rfc3339()).await {
                            tracing::warn!(%error, "Tutorial subscription worker failed");
                        }
                    }
                }
            }
        }),
    ));
    Ok(workers)
}

/// Subscription workers re-check on any publication (a run was queued, an
/// inbox item was reviewed) and otherwise every few seconds, which bounds how
/// late a scheduled run or a rate-limited domain can start.
const SUBSCRIPTION_PACE: Duration = Duration::from_secs(1);
const SUBSCRIPTION_FALLBACK: Duration = Duration::from_secs(5);

fn start_subscription_workers(
    application: Arc<LibraryApplication>,
    cancel: CancellationToken,
    wake: WorkWake,
) -> Vec<LibraryWorkerHandle> {
    let scheduler_application = Arc::clone(&application);
    let scheduler_cancel = cancel.child_token();
    let mut scheduler_wake = wake.clone();
    let mut workers = vec![(
        "library-subscription-scheduler",
        tokio::spawn(async move {
            loop {
                scheduler_wake.mark_seen();
                if let Err(error) = crate::library_subscription_state::schedule_due_runs(
                    &scheduler_application,
                    &chrono::Utc::now().to_rfc3339(),
                ) {
                    tracing::warn!(%error, "Canonical subscription scheduling failed");
                }
                if !scheduler_wake
                    .next(&scheduler_cancel, SUBSCRIPTION_PACE, SUBSCRIPTION_FALLBACK)
                    .await
                {
                    return;
                }
            }
        }),
    )];
    let schedule = Arc::new(Mutex::new(crate::subscriptions::DomainSchedule::new()));
    for index in 0..4 {
        let worker_application = Arc::clone(&application);
        let worker_cancel = cancel.child_token();
        let worker_schedule = Arc::clone(&schedule);
        let mut worker_wake = wake.clone();
        workers.push((
            match index {
                0 => "library-subscription-1",
                1 => "library-subscription-2",
                2 => "library-subscription-3",
                _ => "library-subscription-4",
            },
            tokio::spawn(async move {
                let runner = crate::native_source::NativeSourceRunner::open(&worker_application);
                let worker = crate::subscription_runtime::SubscriptionWorker::with_shared_schedule(
                    &worker_application,
                    runner,
                    worker_schedule,
                    worker_cancel.clone(),
                );
                loop {
                    worker_wake.mark_seen();
                    if let Err(error) = worker.tick(&chrono::Utc::now().to_rfc3339()).await {
                        tracing::warn!(%error, "Canonical subscription worker failed");
                    }
                    if !worker_wake
                        .next(&worker_cancel, SUBSCRIPTION_PACE, SUBSCRIPTION_FALLBACK)
                        .await
                    {
                        return;
                    }
                }
            }),
        ));
    }
    workers
}

fn start_ingest_worker(
    application: Arc<LibraryApplication>,
    cancel: CancellationToken,
    mut wake: WorkWake,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if cancel.is_cancelled() {
                return;
            }
            wake.mark_seen();
            // Undo stopped imports before anything else of theirs runs, then
            // read the next queued task files, then import what is ready.
            let revert_application = Arc::clone(&application);
            match tokio::task::spawn_blocking(move || {
                crate::import_tasks::settle_reverts(&revert_application)
            }).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(%error, "Import undo failed"),
                Err(error) => tracing::warn!(%error, "Import undo worker stopped"),
            }
            if let Err(error) = crate::import_tasks::prepare_task_jobs(&application).await {
                tracing::warn!(%error, "Reading queued import files failed");
            }
            let batch_application = Arc::clone(&application);
            match tokio::task::spawn_blocking(move || {
                let report = crate::library_ingest_runtime::run_batch(&batch_application, 64)?;
                batch_application
                    .library()
                    .settle_finished_tasks(chrono::Utc::now().timestamp_millis())
                    .map_err(|error| error.to_string())?;
                Ok::<_, String>(report)
            }).await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => tracing::warn!(%error, "Canonical ingest batch failed"),
                Err(error) => tracing::warn!(%error, "Canonical ingest worker stopped"),
            }
            if !wake.next(&cancel, Duration::from_millis(25), Duration::from_secs(2)).await {
                return;
            }
        }
    })
}

/// Walks the folders of imports whose scan has not finished: new imports as
/// soon as they are started, interrupted ones after the library reopens.
fn start_import_scan_worker(
    application: Arc<LibraryApplication>,
    cancel: CancellationToken,
    mut wake: WorkWake,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            wake.mark_seen();
            let scan_application = Arc::clone(&application);
            let scan_cancel = cancel.clone();
            match tokio::task::spawn_blocking(move || {
                crate::import_tasks::scan_pending_tasks(&scan_application, &|| {
                    scan_cancel.is_cancelled()
                })
            })
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(%error, "Import scan failed"),
                Err(error) => tracing::warn!(%error, "Import scan worker stopped"),
            }
            if !wake.next(&cancel, Duration::from_millis(50), Duration::from_secs(5)).await {
                return;
            }
        }
    })
}

fn start_watched_folder_worker(
    application: Arc<LibraryApplication>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut idle = tokio::time::interval(Duration::from_secs(30));
        idle.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = idle.tick() => {
                    match crate::library_import::scan_watched_folders(&application).await {
                        Ok(_) => {}
                        Err(error) => tracing::warn!(%error, "Canonical watched-folder scan failed"),
                    }
                }
            }
        }
    })
}

fn start_fts_worker(
    application: Arc<LibraryApplication>,
    cancel: CancellationToken,
    mut wake: WorkWake,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            wake.mark_seen();
            let library = Arc::clone(application.library());
            match tokio::task::spawn_blocking(move || library.settle_fts(256)).await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => tracing::warn!(%error, "Canonical FTS settlement failed"),
                Err(error) => tracing::warn!(%error, "Canonical FTS worker stopped"),
            }
            // The search text of a root changes only through a published
            // write. A batch is small, so that an edit by the user does not
            // wait long for the writer, and the batches follow each other
            // quickly, so that a large import can be searched soon.
            if !wake.next(&cancel, Duration::from_millis(25), Duration::from_secs(30)).await {
                return;
            }
        }
    })
}

fn start_checkpoint_worker(
    application: Arc<LibraryApplication>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // The WAL file is checkpointed into the database every minute. Every
        // fifth minute the projection checkpoint is also written, unless
        // nothing changed since the last one.
        let interval = Duration::from_secs(60);
        let mut tick = 0_u32;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(interval) => {
                    tick = tick.wrapping_add(1);
                    let library = Arc::clone(application.library());
                    let projection = tick.is_multiple_of(5);
                    let result = tokio::task::spawn_blocking(move || {
                        if projection {
                            library.write_projection_checkpoint()?;
                        }
                        library.database().checkpoint_wal_passive()
                    })
                    .await;
                    match result {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => tracing::warn!(%error, "Canonical checkpoint failed"),
                        Err(error) => tracing::warn!(%error, "Canonical checkpoint worker stopped"),
                    }
                }
            }
        }
    })
}

/// How often the sync worker syncs with the cloud folder while the library
/// has no unsent changes, to read the change files of other computers.
const CLOUD_SYNC_INTERVAL: Duration = Duration::from_secs(5);

/// While sync is on, the recorder records the library's changes about a
/// second after they are written; a pass returns at once when nothing was
/// written since the last one. While the library is also connected to a
/// cloud folder and sync is not paused, the worker syncs with the folder
/// (`Library::sync_with_cloud`) every `CLOUD_SYNC_INTERVAL`, and in the
/// second after the recorder recorded changes. After a sync fails, for
/// example because the cloud folder is not available, the next sync waits
/// for the interval. Library writes never wait for the worker: it uses the
/// sync file's own connection and writes the library only in small
/// transactions at background priority.
///
/// After that the worker downloads the originals that this computer lacks
/// for at most `DOWNLOAD_BUDGET` (`cloud_sync::download_originals`), and
/// sends the event `picto:originals` when it downloaded some or the number
/// left to download changed. While there are originals to download, the
/// next round starts at once.
fn start_sync_worker(
    application: Arc<LibraryApplication>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut computer = None;
        let mut last_sync: Option<std::time::Instant> = None;
        let mut failed = false;
        let mut pause = Duration::from_secs(1);
        let mut left = (0, 0);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(pause) => {
                    pause = Duration::from_secs(1);
                    if !application.library().sync_on() {
                        continue;
                    }
                    if computer.is_none() {
                        computer = crate::cloud_sync::this_computer();
                    }
                    let computer = computer.clone();
                    let due = last_sync.is_none_or(|time| time.elapsed() >= CLOUD_SYNC_INTERVAL);
                    let library = Arc::clone(application.library());
                    let result = tokio::task::spawn_blocking(move || {
                        library.record_sync_changes()?;
                        let Some(computer) = computer else { return Ok(false) };
                        if !due && (failed || !library.has_unsent_sync_changes()?) {
                            return Ok(false);
                        }
                        library.sync_with_cloud(&computer).map(|_| true)
                    })
                    .await;
                    match result {
                        Ok(Ok(synced)) => {
                            if synced {
                                last_sync = Some(std::time::Instant::now());
                                failed = false;
                            }
                        }
                        Ok(Err(error)) => {
                            tracing::warn!(%error, "Sync failed");
                            last_sync = Some(std::time::Instant::now());
                            failed = true;
                        }
                        Err(error) => tracing::warn!(%error, "Sync worker stopped"),
                    }
                    let downloader = Arc::clone(&application);
                    let result = tokio::task::spawn_blocking(move || {
                        let downloaded = crate::cloud_sync::download_originals(&downloader, DOWNLOAD_BUDGET)?;
                        let left = downloader.library().original_downloads().map_err(|error| error.to_string())?;
                        Ok::<_, String>((downloaded, left))
                    })
                    .await;
                    match result {
                        Ok(Ok((downloaded, now_left))) => {
                            if !downloaded.is_empty() || now_left != left {
                                crate::events::emit(
                                    "picto:originals",
                                    &serde_json::json!({
                                        "downloaded": downloaded,
                                        "left": now_left.0,
                                        "bytes": now_left.1,
                                    }),
                                );
                                left = now_left;
                            }
                            if !downloaded.is_empty() {
                                pause = Duration::ZERO;
                            }
                        }
                        Ok(Err(error)) => tracing::warn!(%error, "Downloading originals failed"),
                        Err(error) => tracing::warn!(%error, "Downloading originals stopped"),
                    }
                }
            }
        }
    })
}

/// How long the sync worker downloads originals in one round, so that a sync
/// that is due does not wait longer than that for the downloads.
const DOWNLOAD_BUDGET: Duration = Duration::from_secs(2);

fn start_derivative_worker(
    application: Arc<LibraryApplication>,
    cancel: CancellationToken,
    mut wake: WorkWake,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut duplicate_scan_dirty = false;
        loop {
            wake.mark_seen();
            if let Err(error) = crate::library_media_runtime::drain_blob_cleanup(&application, 8) {
                tracing::warn!(%error, "Canonical blob cleanup failed");
            }
            match crate::library_media_runtime::drain_batch(&application, 8).await {
                Err(error) => tracing::warn!(%error, "Canonical derivative batch failed"),
                Ok(report) => {
                    for file_hash in &report.thumbnails_changed {
                        crate::events::emit(
                            "picto:thumbnail-changed",
                            &serde_json::json!({ "fileHash": file_hash }),
                        );
                    }
                    duplicate_scan_dirty |= report.perceptual_hashes_updated != 0;
                    if duplicate_scan_dirty {
                        match crate::library_media_runtime::settle_new_perceptual_hashes(
                            Arc::clone(&application),
                            1,
                        ).await {
                            Ok(Some(_)) => duplicate_scan_dirty = false,
                            Ok(None) => {}
                            Err(error) => tracing::warn!(%error, "Automatic duplicate scan failed"),
                        }
                    }
                }
            }
            // A failed job is tried again after a delay. The worker looks
            // for work at least every two seconds, so that it finds such a
            // job soon after its delay ends.
            if !wake.next(&cancel, Duration::from_millis(50), Duration::from_secs(2)).await {
                return;
            }
        }
    })
}

fn start_ai_tag_worker(
    application: Arc<LibraryApplication>,
    cancel: CancellationToken,
    mut wake: WorkWake,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            wake.mark_seen();
            if let Err(error) = crate::ai_runtime::drain_auto_tag_work(&application, 8).await {
                tracing::warn!(%error, "Canonical AI-tag worker failed");
            }
            if !wake.next(&cancel, Duration::from_millis(100), Duration::from_secs(3)).await {
                return;
            }
        }
    })
}
