//! Free space and the disk reserve (D104). Downloads, unpacking, imports and cover copies all
//! write to the media drives; a full drive stops all of them at once. The built-in engines
//! keep the reserve free: a new download starts only when it and its unpacked copy fit above
//! it, a running one waits at the reserve until space returns. The services page shows every
//! drive the server writes to.

use std::path::Path;

use serde::Serialize;
use symmedia_domain::permissions::Libraries;

use crate::store::{Store, StoreError};

/// Server setting: the reserve in GB (decimal, as drives are sold).
pub const RESERVE_SETTING: &str = "disk_reserve_gb";
/// About 1 % of a 4 TB drive: room for an unpack, imports, covers and the logs. Unit tests
/// run on machines with little free space, so there it is off unless a test sets it.
pub const DEFAULT_RESERVE_GB: u64 = if cfg!(test) { 0 } else { 50 };
pub const GB: u64 = 1_000_000_000;

/// Free bytes for unprivileged writers on the drive holding `path`; a folder that does not
/// exist yet counts by its nearest existing parent. `None` when nothing can be read.
pub fn free_bytes(path: &Path) -> Option<u64> {
    stat(path).map(|(free, _)| free)
}

fn stat(path: &Path) -> Option<(u64, u64)> {
    let existing = path.ancestors().find(|p| p.exists())?;
    let v = rustix::fs::statvfs(existing).ok()?;
    Some((v.f_bavail * v.f_frsize, v.f_blocks * v.f_frsize))
}

/// One drive the server writes to, named by the folders on it.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Volume {
    pub folders: Vec<String>,
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub reserve_bytes: u64,
}

impl Volume {
    pub fn below_reserve(&self) -> bool {
        self.free_bytes < self.reserve_bytes
    }
}

impl Store {
    pub fn disk_reserve_gb(&self) -> Result<u64, StoreError> {
        Ok(self
            .setting(RESERVE_SETTING)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_RESERVE_GB))
    }

    pub fn disk_reserve_bytes(&self) -> Result<u64, StoreError> {
        Ok(self.disk_reserve_gb()?.saturating_mul(GB))
    }

    /// The download folders of the built-in engines and the library folders, one entry per
    /// drive (same device id), in that order.
    pub fn volumes(&self) -> Result<Vec<Volume>, StoreError> {
        let reserve = self.disk_reserve_bytes()?;
        let mut folders: Vec<String> = self
            .download_clients()?
            .into_iter()
            .filter(|c| c.enabled)
            .filter_map(|c| c.options.download_dir)
            .collect();
        folders.extend(
            self.list_libraries(&Libraries::All)?
                .into_iter()
                .map(|l| l.path),
        );
        let mut out: Vec<(u64, Volume)> = Vec::new();
        for folder in folders {
            let path = Path::new(&folder);
            let Some(dev) = path
                .ancestors()
                .find_map(|p| std::fs::metadata(p).ok())
                .map(|m| std::os::unix::fs::MetadataExt::dev(&m))
            else {
                continue;
            };
            let Some((free, total)) = stat(path) else {
                continue;
            };
            match out.iter_mut().find(|(d, _)| *d == dev) {
                Some((_, v)) if !v.folders.contains(&folder) => v.folders.push(folder),
                Some(_) => {}
                None => out.push((
                    dev,
                    Volume {
                        folders: vec![folder],
                        free_bytes: free,
                        total_bytes: total,
                        reserve_bytes: reserve,
                    },
                )),
            }
        }
        Ok(out.into_iter().map(|(_, v)| v).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_folder_counts_by_its_parent_and_folders_share_their_drive() {
        let dir = tempfile::tempdir().unwrap();
        assert!(free_bytes(&dir.path().join("not/there/yet")).is_some_and(|f| f > 0));
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.disk_reserve_gb().unwrap(), DEFAULT_RESERVE_GB);
        store.set_setting(RESERVE_SETTING, "7").unwrap();
        assert_eq!(store.disk_reserve_bytes().unwrap(), 7 * GB);
        for (i, name) in ["a", "b"].iter().enumerate() {
            let path = dir.path().join(name);
            std::fs::create_dir(&path).unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO library (id, name, kind, path, created_at) VALUES (?1, ?2, 'movie', ?3, 0)",
                    rusqlite::params![i as i64 + 1, name, path.to_string_lossy()],
                )
                .unwrap();
        }
        let volumes = store.volumes().unwrap();
        assert_eq!(volumes.len(), 1, "both folders lie on the same drive");
        assert_eq!(volumes[0].folders.len(), 2);
        assert_eq!(volumes[0].reserve_bytes, 7 * GB);
        assert!(volumes[0].total_bytes >= volumes[0].free_bytes);
    }
}
