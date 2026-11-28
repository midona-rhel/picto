//! Cloud sync in the application core: what sync needs to know about this
//! computer, turning sync on, opening a library from the cloud, pausing,
//! turning sync off, and downloading the originals that this computer lacks
//! into the blob store. The sync itself is
//! `picto_library::Library::sync_with_cloud`; the worker `library-sync` in
//! `library_runtime` runs it and the downloads in the background.

use std::path::Path;

use picto_library::SyncComputer;

use crate::library_application::LibraryApplication;

/// Turns sync on for the open library with a new cloud library named `name`
/// in `folder`, the folder of the Google Drive or Dropbox app. Returns the
/// id of the cloud library.
pub fn turn_on(application: &LibraryApplication, folder: &Path, name: &str) -> Result<String, String> {
    let computer = this_computer().ok_or("this computer has no machine id")?;
    application.library().turn_on_sync(folder, name, &computer).map_err(|error| error.to_string())
}

/// Creates a new library in the folder `root` and opens the cloud library
/// `library_id` in `folder` in it: the library reads the cloud library's
/// snapshots and change files and gets everything they hold, except the
/// original files, which the worker `library-sync` downloads afterwards.
pub fn open_from_cloud(root: &Path, folder: &Path, library_id: &str) -> Result<LibraryApplication, String> {
    let computer = this_computer().ok_or("this computer has no machine id")?;
    let application = LibraryApplication::create(root)?;
    application.library().open_from_cloud(folder, library_id, &computer).map_err(|error| error.to_string())?;
    Ok(application)
}

/// Pauses or resumes sync: while it is paused, the library records its
/// changes but reads and writes nothing in the cloud folder.
pub fn set_paused(application: &LibraryApplication, paused: bool) -> Result<(), String> {
    application.library().set_sync_paused(paused).map_err(|error| error.to_string())
}

/// Turns sync off: the sync file is deleted, and the cloud library stays in
/// the cloud folder until the user deletes it.
pub fn turn_off(application: &LibraryApplication) -> Result<(), String> {
    application.library().stop_sync_recording().map_err(|error| error.to_string())
}

/// How many originals one call of `Library::originals_to_download` returns at
/// most.
const DOWNLOAD_BATCH: usize = 16;

/// Downloads, for about `budget`, the originals that this computer lacks and
/// the cloud folder has: copies each one into the blob store, which checks
/// its hash, and notes them in the library, which queues their thumbnails
/// and the other work an import queues. An original that cannot be copied,
/// for example because the cloud app has not finished copying it, is tried
/// again on a later round through the files. Returns the content hashes of
/// the originals it downloaded.
pub fn download_originals(application: &LibraryApplication, budget: std::time::Duration) -> Result<Vec<String>, String> {
    let started = std::time::Instant::now();
    let mut downloaded = Vec::new();
    while started.elapsed() < budget {
        let originals = application.library().originals_to_download(DOWNLOAD_BATCH).map_err(|error| error.to_string())?;
        if originals.is_empty() {
            break;
        }
        let mut stored = Vec::new();
        for original in originals {
            let extension = original
                .path
                .extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or_else(|| crate::blob_store::mime_to_extension(&original.mime))
                .to_owned();
            let copied = application
                .blobs()
                .write_original_from_path(&original.content_hash, &original.path, Some(&extension))
                .and_then(|()| application.blobs().original_path_with_ext(&original.content_hash, Some(&extension)));
            match copied {
                Ok(path) => stored.push((original.content_hash, path)),
                Err(error) => tracing::warn!(hash = %original.content_hash, %error, "An original could not be downloaded"),
            }
        }
        application.library().attach_originals(&stored).map_err(|error| error.to_string())?;
        downloaded.extend(stored.into_iter().map(|(hash, _)| hash));
    }
    Ok(downloaded)
}

/// This computer: its machine id, its name and the version of Picto.
/// Returns `None` when the app has no data folder, or the machine id cannot
/// be read from it or written into it.
pub fn this_computer() -> Option<SyncComputer> {
    Some(SyncComputer {
        machine_id: machine_id()?,
        name: computer_name(),
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
    })
}

/// A random id that is made once and kept in the file `machine-id` of the
/// app's data folder. The data folder belongs to one user on one computer,
/// so a library folder that is copied to another computer finds another id
/// there.
fn machine_id() -> Option<String> {
    let path = crate::state::application_data_root()?.join("machine-id");
    if let Ok(text) = std::fs::read_to_string(&path) {
        let id = text.trim();
        if !id.is_empty() {
            return Some(id.to_owned());
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    std::fs::create_dir_all(path.parent()?).ok()?;
    std::fs::write(&path, &id).ok()?;
    Some(id)
}

/// The name of the computer on the network, or `Computer` when the system
/// gives none.
fn computer_name() -> String {
    #[cfg(unix)]
    {
        let mut buffer = [0_u8; 256];
        // SAFETY: `gethostname` writes at most `buffer.len()` bytes into
        // `buffer`.
        if unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } == 0 {
            let length = buffer.iter().position(|byte| *byte == 0).unwrap_or(buffer.len());
            let name = String::from_utf8_lossy(&buffer[..length]).into_owned();
            if !name.is_empty() {
                return name;
            }
        }
    }
    #[cfg(windows)]
    if let Some(name) = std::env::var("COMPUTERNAME").ok().filter(|name| !name.is_empty()) {
        return name;
    }
    "Computer".to_owned()
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage};
    use picto_library::{
        ImmutableMediaFacts, Lifecycle, OriginalState, PreparedImport, PreparedIngestJob, PreparedIngestPayload,
        Rating,
    };
    use sha2::{Digest, Sha256};

    use super::*;

    fn computer(name: &str) -> SyncComputer {
        SyncComputer { machine_id: name.into(), name: name.into(), app_version: "test".into() }
    }

    /// Imports a small generated picture of the colour `shade` into
    /// `application`, as a manual import does, which keeps the original in
    /// the blob store. Returns its content hash.
    fn import(application: &LibraryApplication, directory: &Path, shade: u8) -> String {
        let source = directory.join(format!("picture-{shade}.png"));
        RgbImage::from_pixel(16, 16, Rgb([shade, 80, 160])).save(&source).unwrap();
        let bytes = std::fs::read(&source).unwrap();
        let content_hash = hex::encode(Sha256::digest(&bytes));
        application
            .library()
            .enqueue_ingest_job(
                &PreparedIngestJob {
                    job_key: format!("manual:{shade}"),
                    source_kind: "manual".into(),
                    source_path: source.to_string_lossy().into_owned(),
                    source_item_id: None,
                    delete_after_ingest: false,
                    payload: PreparedIngestPayload::Item(PreparedImport {
                        stable_key: format!("picture-{shade}"),
                        media_name: format!("picture-{shade}.png"),
                        file_path: source.to_string_lossy().into_owned(),
                        facts: ImmutableMediaFacts {
                            mime: "image/png".into(),
                            size_bytes: bytes.len() as u64,
                            width: Some(16),
                            height: Some(16),
                            duration_ms: None,
                            frame_count: Some(1),
                            content_hash: content_hash.clone(),
                            perceptual_hash: None,
                            palette: Vec::new(),
                        },
                        lifecycle: Lifecycle::Active,
                        rating: Rating::Unrated,
                        notes: None,
                        tags: Vec::new(),
                        folders: Vec::new(),
                        source_urls: Vec::new(),
                        source_identity: None,
                        imported_at_ms: 1_700_000_000_000,
                        captured_at_ms: None,
                    }),
                },
                "2026-11-28T12:00:00Z",
            )
            .unwrap();
        crate::library_ingest_runtime::run_batch(application, 64).unwrap();
        content_hash
    }

    #[tokio::test]
    async fn every_item_ends_with_its_original_on_every_computer_and_one_never_uploaded_is_missing() {
        let directory = tempfile::tempdir().unwrap();
        let cloud = directory.path().join("cloud");
        std::fs::create_dir(&cloud).unwrap();
        let first = LibraryApplication::create(directory.path().join("first")).unwrap();
        let one = import(&first, directory.path(), 10);
        // The original of this item was only on a computer that was lost
        // before it uploaded the original: the item reaches the others, its
        // original never does.
        let lost = import(&first, directory.path(), 20);
        first.blobs().delete(&lost).unwrap();
        let library_id = first.library().turn_on_sync(&cloud, "library", &computer("first")).unwrap();

        let second = LibraryApplication::create(directory.path().join("second")).unwrap();
        second.library().open_from_cloud(&cloud, &library_id, &computer("second")).unwrap();
        let two = import(&second, directory.path(), 30);
        second.library().sync_with_cloud(&computer("second")).unwrap();
        let third = LibraryApplication::create(directory.path().join("third")).unwrap();
        third.library().open_from_cloud(&cloud, &library_id, &computer("third")).unwrap();
        first.library().sync_with_cloud(&computer("first")).unwrap();

        for (name, application) in [("first", &first), ("second", &second), ("third", &third)] {
            assert!(application.library().original_downloads().unwrap().0 > 0, "{name} has originals to download");
            download_originals(application, std::time::Duration::from_secs(30)).unwrap();
            for hash in [&one, &two] {
                assert!(application.blobs().find_original(hash, Some("png")).unwrap().is_some(), "{name} has {hash}");
                assert_eq!(application.library().original_state(hash).unwrap(), OriginalState::Here);
            }
            assert_eq!(application.library().original_downloads().unwrap(), (0, 0), "{name} has nothing left to download");
        }
        for application in [&second, &third] {
            assert_eq!(application.library().original_state(&lost).unwrap(), OriginalState::Missing);
        }

        // A downloaded original gets its thumbnail as an imported one does.
        let report = crate::library_media_runtime::drain_batch(&third, 16).await.unwrap();
        assert_eq!(report.failed + report.retried, 0);
        for hash in [&one, &two] {
            assert!(third.blobs().find_thumbnail_path(hash).unwrap().is_some());
        }
    }
}
