//! The words that the Cloud section of the Settings window and the Library
//! Manager share for cloud sync: the names of the cloud apps and what a
//! long step of turning sync on or of opening a library from the cloud is
//! doing.
use crate::i18n::en;
use picto_library::{SyncProgress, SyncStep};

/// The name of a cloud app (`google_drive` or `dropbox`, as the core names
/// them) as the app shows it.
pub fn provider_name(provider: &str) -> &'static str {
    match provider {
        "google_drive" => en("Google Drive"),
        "dropbox" => en("Dropbox"),
        _ => crate::i18n::t("Folder"),
    }
}

/// What a step of turning sync on, or of opening a library from the cloud,
/// is doing, with how many of its parts are done when they are counted.
pub fn step_text(progress: &SyncProgress) -> String {
    let count = |noun: &str| {
        if progress.total == 0 {
            String::new()
        } else {
            format!(
                ": {} of {} {noun}",
                crate::i18n::format::grouped(progress.done),
                crate::i18n::format::grouped(progress.total)
            )
        }
    };
    match progress.step {
        SyncStep::Recording => en("Recording the library").to_owned(),
        SyncStep::Uploading => format!("{}{}", en("Uploading originals"), count("files")),
        SyncStep::Snapshot => en("Writing the first snapshot").to_owned(),
        SyncStep::Reading => format!("{}{}", en("Reading the cloud library"), count("files")),
        SyncStep::Writing => format!("{}{}", en("Writing the library"), count("entries")),
    }
}

/// The share of a step that is done, or `None` when its parts are not
/// counted.
pub fn share(progress: &SyncProgress) -> Option<f32> {
    (progress.total > 0).then(|| progress.done as f32 / progress.total as f32)
}
