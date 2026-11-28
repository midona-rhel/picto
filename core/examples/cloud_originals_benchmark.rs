//! Measures how fast originals go through a cloud folder: a library with
//! generated pictures turns sync on, which uploads their originals into a
//! stand-in folder, and a second library opens the cloud library and
//! downloads them into its blob store, as the sync worker does.
//!
//! `cargo run --release -p picto_core --example cloud_originals_benchmark -- [pictures] [side]`
//! (defaults: 500 pictures of 800 × 800 pixels of noise, about 1.9 MB each
//! as PNG). Everything is written in a temporary folder that is deleted at
//! the end. Prints the time and the rate of the upload and of the download.
//! The output is a local measurement; never commit it.
use std::time::{Duration, Instant};

use image::{Rgb, RgbImage};
use picto_core::library_application::LibraryApplication;
use picto_library::{
    ImmutableMediaFacts, Lifecycle, PreparedImport, PreparedIngestJob, PreparedIngestPayload,
    Rating, SyncComputer,
};
use rand::Rng;
use sha2::{Digest, Sha256};

fn main() -> Result<(), String> {
    let arg = |index: usize, default: u32| {
        std::env::args()
            .nth(index)
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let (pictures, side) = (arg(1, 500), arg(2, 800));
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let cloud = directory.path().join("cloud");
    std::fs::create_dir(&cloud).map_err(|error| error.to_string())?;
    let first = LibraryApplication::create(directory.path().join("first"))?;
    let sources = directory.path().join("sources");
    std::fs::create_dir(&sources).map_err(|error| error.to_string())?;
    let mut random = rand::thread_rng();
    let mut bytes_total = 0_u64;
    for index in 0..pictures {
        let source = sources.join(format!("picture-{index}.png"));
        RgbImage::from_fn(side, side, |_, _| Rgb(random.gen()))
            .save(&source)
            .map_err(|error| error.to_string())?;
        let bytes = std::fs::read(&source).map_err(|error| error.to_string())?;
        bytes_total += bytes.len() as u64;
        let content_hash = hex::encode(Sha256::digest(&bytes));
        first
            .library()
            .enqueue_ingest_job(
                &PreparedIngestJob {
                    job_key: format!("manual:{index}"),
                    source_kind: "manual".into(),
                    source_path: source.to_string_lossy().into_owned(),
                    source_item_id: None,
                    delete_after_ingest: true,
                    payload: PreparedIngestPayload::Item(PreparedImport {
                        stable_key: format!("picture-{index}"),
                        media_name: format!("picture-{index}.png"),
                        file_path: source.to_string_lossy().into_owned(),
                        facts: ImmutableMediaFacts {
                            mime: "image/png".into(),
                            size_bytes: bytes.len() as u64,
                            width: Some(side),
                            height: Some(side),
                            duration_ms: None,
                            frame_count: Some(1),
                            content_hash,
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
            .map_err(|error| error.to_string())?;
    }
    while picto_core::library_ingest_runtime::run_batch(&first, 64)?.claimed > 0 {}
    let megabytes = bytes_total as f64 / 1_000_000.;
    println!("{pictures} originals, {megabytes:.1} MB");

    let computer = |name: &str| SyncComputer {
        machine_id: name.into(),
        name: name.into(),
        app_version: "benchmark".into(),
    };
    let started = Instant::now();
    let library_id = first
        .library()
        .turn_on_sync(&cloud, "benchmark", &computer("first"))
        .map_err(|error| error.to_string())?;
    let seconds = started.elapsed().as_secs_f64();
    println!("upload (turn_on_sync): {seconds:.2} s, {:.0} MB/s", megabytes / seconds);

    let second = LibraryApplication::create(directory.path().join("second"))?;
    second
        .library()
        .open_from_cloud(&cloud, &library_id, &computer("second"))
        .map_err(|error| error.to_string())?;
    let started = Instant::now();
    let mut downloaded = 0;
    loop {
        let round = picto_core::cloud_sync::download_originals(&second, Duration::from_secs(2))?;
        if round.is_empty() {
            break;
        }
        downloaded += round.len();
    }
    let seconds = started.elapsed().as_secs_f64();
    println!("download ({downloaded} originals): {seconds:.2} s, {:.0} MB/s", megabytes / seconds);
    Ok(())
}
