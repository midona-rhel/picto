//! The original files of a library that syncs through a cloud folder. A sync
//! uploads the originals that this computer has and the cloud folder lacks.
//! The application downloads the originals that this computer lacks: it asks
//! for the next ones (`originals_to_download`), copies them into its blob
//! store, and notes them as here (`attach_originals`), which queues the
//! thumbnail and the other work that an import queues.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rusqlite::OptionalExtension;

use super::*;
use crate::sync::cloud::{CloudFolder, CloudOriginal, OriginalState, SyncProgress, SyncStep};

/// How many files without an original one call of `originals_to_download`
/// looks at for each original it returns at most, so that a call takes about
/// the same time however many originals the cloud folder lacks.
const LOOKS_PER_DOWNLOAD: usize = 8;

impl Library {
    /// Up to `limit` originals that this computer does not have and the
    /// cloud folder has, of the files of items in the library. The files are
    /// taken in the order of their ids, starting after the last file that
    /// the previous call looked at, and from the beginning again after the
    /// last one. A file whose original the cloud folder does not have is
    /// noted as missing until a later call finds it there. Returns nothing
    /// before a sync has found the cloud folder, and while sync is paused.
    pub fn originals_to_download(&self, limit: usize) -> Result<Vec<CloudOriginal>> {
        let (folder, cursor) = {
            let originals = self.sync.originals.lock();
            let Some(folder) = originals.folder.clone() else { return Ok(Vec::new()) };
            (folder, originals.cursor)
        };
        // Without the folder every original would seem missing.
        if !folder.is_available() {
            return Ok(Vec::new());
        }
        let looks = limit.saturating_mul(LOOKS_PER_DOWNLOAD).max(1);
        let rows = self.database.read(WorkPriority::Maintenance, |connection| {
            let mut statement = connection.prepare_cached(
                "SELECT file.file_id, file.content_hash, file.mime, file.size_bytes FROM media_file file
                 WHERE file.file_path = '' AND file.file_id > ?1
                   AND EXISTS (SELECT 1 FROM media_item media WHERE media.file_id = file.file_id)
                 ORDER BY file.file_id LIMIT ?2",
            )?;
            let rows = statement.query_map(rusqlite::params![cursor, looks as i64], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, i64>(3)?))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        let mut found = Vec::new();
        let mut missing = Vec::new();
        let mut last = None;
        for (file_id, content_hash, mime, size_bytes) in &rows {
            if found.len() == limit {
                break;
            }
            last = Some(*file_id);
            match folder.find_original(content_hash) {
                Some(path) => found.push(CloudOriginal {
                    content_hash: content_hash.clone(),
                    mime: mime.clone(),
                    size_bytes: (*size_bytes).max(0) as u64,
                    path,
                }),
                None => missing.push((content_hash.clone(), *size_bytes)),
            }
        }
        let mut originals = self.sync.originals.lock();
        for original in &found {
            originals.missing.remove(&original.content_hash);
        }
        originals.missing.extend(missing);
        originals.cursor = match last {
            Some(last) if rows.len() == looks || found.len() == limit => last,
            _ => 0,
        };
        Ok(found)
    }

    /// Notes that the originals `stored`, each a content hash with the path
    /// of the original in this library's blob store, are on this computer
    /// now, and queues the thumbnail, the dominant colours and the
    /// perceptual hash of each, as an import does. A file that has a path
    /// already, or that no item uses any more, is left as it is. Returns how
    /// many files it noted.
    pub fn attach_originals(&self, stored: &[(String, PathBuf)]) -> Result<usize> {
        if stored.is_empty() {
            return Ok(0);
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as i64);
        let attached = self.database.maintenance_write(WorkPriority::Maintenance, |transaction| {
            let mut attached = 0;
            for (content_hash, path) in stored {
                let path = path
                    .to_str()
                    .ok_or_else(|| LibraryError::InvalidInput(format!("the path {} is not valid Unicode", path.display())))?;
                let file = transaction
                    .prepare_cached(
                        "UPDATE media_file SET file_path = ?2
                         WHERE content_hash = ?1 AND file_path = ''
                           AND EXISTS (SELECT 1 FROM media_item media WHERE media.file_id = media_file.file_id)
                         RETURNING file_id, perceptual_hash IS NULL, palette_json = '[]'",
                    )?
                    .query_row(rusqlite::params![content_hash, path], |row| {
                        Ok((row.get::<_, u32>(0)?, row.get::<_, bool>(1)?, row.get::<_, bool>(2)?))
                    })
                    .optional()?;
                let Some((file_id, no_perceptual_hash, no_palette)) = file else { continue };
                ingest::enqueue_file_work(transaction, file_id, content_hash, "thumbnail", now)?;
                if no_palette {
                    ingest::enqueue_file_work(transaction, file_id, content_hash, "dominant_colors", now)?;
                }
                if no_perceptual_hash {
                    ingest::enqueue_file_work(transaction, file_id, content_hash, "perceptual_hash", now)?;
                }
                attached += 1;
            }
            Ok(attached)
        })?;
        let mut originals = self.sync.originals.lock();
        for (content_hash, _) in stored {
            originals.missing.remove(content_hash);
        }
        Ok(attached)
    }

    /// How many originals of the files of items in the library are left to
    /// download, and how many bytes they have. The originals that the cloud
    /// folder did not have when the downloads last looked for them are not
    /// counted, because they cannot be downloaded.
    pub fn original_downloads(&self) -> Result<(u64, u64)> {
        let (count, bytes) = self.database.read(WorkPriority::Maintenance, |connection| {
            Ok(connection.query_row(
                "SELECT COUNT(*), COALESCE(SUM(file.size_bytes), 0) FROM media_file file
                 WHERE file.file_path = ''
                   AND EXISTS (SELECT 1 FROM media_item media WHERE media.file_id = file.file_id)",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )?)
        })?;
        let originals = self.sync.originals.lock();
        let missing_bytes = originals.missing.values().sum::<i64>();
        Ok((
            (count - originals.missing.len() as i64).max(0) as u64,
            (bytes - missing_bytes).max(0) as u64,
        ))
    }

    /// Whether this computer has the original with the content hash
    /// `content_hash`, and when it does not, whether the cloud folder has it.
    pub fn original_state(&self, content_hash: &str) -> Result<OriginalState> {
        let path = self.database.read(WorkPriority::VisibleRead, |connection| {
            Ok(connection
                .query_row("SELECT file_path FROM media_file WHERE content_hash = ?1", [content_hash], |row| {
                    row.get::<_, String>(0)
                })
                .optional()?)
        })?;
        if path.is_some_and(|path| !path.is_empty()) {
            return Ok(OriginalState::Here);
        }
        let folder = self.sync.originals.lock().folder.clone();
        Ok(match folder {
            Some(folder) if folder.is_available() && folder.find_original(content_hash).is_none() => OriginalState::Missing,
            Some(_) => OriginalState::Downloading,
            None if self.sync.on() => OriginalState::Downloading,
            None => OriginalState::Missing,
        })
    }

    /// Copies into `folder` the originals with the content hashes `hashes`
    /// that this library has and the cloud folder lacks. A file whose
    /// original is not on the disk is left out. Returns how many it copied.
    pub(super) fn upload_originals(&self, folder: &CloudFolder, hashes: &[&str]) -> Result<usize> {
        if hashes.is_empty() {
            return Ok(0);
        }
        let paths = self.database.read(WorkPriority::Maintenance, |connection| {
            let mut statement =
                connection.prepare_cached("SELECT file_path FROM media_file WHERE content_hash = ?1 AND file_path <> ''")?;
            let mut paths = Vec::new();
            for hash in hashes {
                if let Some(path) = statement.query_row([hash], |row| row.get::<_, String>(0)).optional()? {
                    paths.push((*hash, PathBuf::from(path)));
                }
            }
            Ok(paths)
        })?;
        upload(folder, paths, |_| {})
    }

    /// Copies into `folder` the originals of the files of items in the
    /// library that this computer has and that are not among `cloud`, the
    /// originals in the cloud folder. Without `cloud`, the folder is listed
    /// when the library has originals at all, so that a new library that is
    /// opened from the cloud does not list the cloud library's originals.
    /// Returns how many it copied.
    pub(super) fn upload_missing_originals(&self, folder: &CloudFolder, cloud: Option<&HashSet<String>>) -> Result<usize> {
        let local = self.database.read(WorkPriority::Maintenance, |connection| {
            let mut statement = connection.prepare(
                "SELECT file.content_hash, file.file_path FROM media_file file
                 WHERE file.file_path <> '' AND length(file.content_hash) = 64
                   AND EXISTS (SELECT 1 FROM media_item media WHERE media.file_id = file.file_id)",
            )?;
            let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        if local.is_empty() {
            return Ok(0);
        }
        let listed;
        let cloud = match cloud {
            Some(cloud) => cloud,
            None => {
                listed = folder.originals()?;
                &listed
            }
        };
        let missing = local
            .iter()
            .filter(|(hash, _)| !cloud.contains(hash))
            .map(|(hash, path)| (hash.as_str(), PathBuf::from(path)))
            .collect::<Vec<_>>();
        if missing.is_empty() {
            return Ok(0);
        }
        // Uploading every original of a library can take hours, so
        // `sync_status` shows how many files are done.
        let total = missing.len() as u64;
        let progress = |done: u64| self.set_sync_progress(Some(SyncProgress { step: SyncStep::Uploading, done, total }));
        let uploaded = upload(folder, missing, progress);
        self.set_sync_progress(None);
        uploaded
    }
}

/// Copies each original of `originals`, a content hash with the path of the
/// file, into `folder`, unless the file is not on the disk or the folder has
/// it already. Returns how many it copied.
fn upload(folder: &CloudFolder, originals: Vec<(&str, PathBuf)>, progress: impl Fn(u64)) -> Result<usize> {
    let mut copied = 0;
    for (index, (hash, path)) in originals.into_iter().enumerate() {
        progress(index as u64);
        if Path::new(&path).is_file() && folder.upload_original(hash, &path)? {
            copied += 1;
        }
    }
    Ok(copied)
}
