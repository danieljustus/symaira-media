//! A quality replacement names one existing file, not every version of a title.

use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::store::{Store, StoreError};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replacement {
    pub file_id: i64,
    pub title_id: i64,
    pub library_id: i64,
    pub episode_id: Option<i64>,
    fingerprint: String,
}

pub(crate) struct ExistingFile {
    pub identity: Replacement,
    pub root: PathBuf,
    pub rel: String,
}

impl Store {
    pub(crate) fn replacement_file(
        &self,
        title: i64,
        file: i64,
    ) -> Result<Option<ExistingFile>, StoreError> {
        let Some((library, episode, root, rel)) = self
            .conn()
            .query_row(
                "SELECT f.library_id, f.episode_id, l.path, f.rel_path FROM media_file f
             JOIN library l ON l.id = f.library_id WHERE f.title_id = ?1 AND f.id = ?2",
                params![title, file],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let rel_path = Path::new(&rel);
        if !rel_path
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            return Ok(None);
        }
        let Ok(root) = Path::new(&root).canonicalize() else {
            return Ok(None);
        };
        let path = root.join(&rel);
        let Ok(meta) = path.symlink_metadata() else {
            return Ok(None);
        };
        if !meta.is_file() || !path.canonicalize().is_ok_and(|p| p == path) {
            return Ok(None);
        }
        let stamp = format!(
            "{root:?}/{rel:?}:{}:{}:{}:{}:{}:{}:{}",
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec()
        );
        let fingerprint = hex::encode(Sha256::digest(stamp));
        Ok(Some(ExistingFile {
            identity: Replacement {
                file_id: file,
                title_id: title,
                library_id: library,
                episode_id: episode,
                fingerprint,
            },
            root,
            rel,
        }))
    }
}

impl Replacement {
    pub(crate) fn current(&self, s: &Store) -> Result<Option<ExistingFile>, StoreError> {
        Ok(s.replacement_file(self.title_id, self.file_id)?
            .filter(|f| f.identity == *self))
    }
}
