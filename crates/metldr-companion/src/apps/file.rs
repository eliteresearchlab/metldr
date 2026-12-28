//! The files behind a connection: another app's settings and metldr's private receipts. Every
//! write is a new file renamed into place, so no reader ever sees half of one.

use crate::Result;
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

const SETTINGS_MAX: u64 = 1024 * 1024;

/// A settings file as it was read. A symbolic link is followed to the reader's own file and stays.
pub(super) struct Settings {
    path: PathBuf,
    /// `None` when the file does not exist yet.
    pub(super) bytes: Option<Vec<u8>>,
    mode: u32,
}

impl Settings {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let path = match path.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if path.symlink_metadata().is_ok() {
                    return Err("Its settings file is a link that leads nowhere.".into());
                }
                let folder = path.parent().ok_or("settings path has no folder")?.canonicalize()?;
                let path = folder.join(path.file_name().ok_or("settings path has no name")?);
                own(&folder)?;
                return Ok(Self { path, bytes: None, mode: 0o600 });
            }
            Err(error) => return Err(error.into()),
        };
        own(path.parent().ok_or("settings path has no folder")?)?;
        let mode = own(&path)?;
        Ok(Self { bytes: Some(read(&path)?), path, mode })
    }

    pub(super) fn text(&self) -> Result<Option<&str>> {
        Ok(self.bytes.as_deref().map(std::str::from_utf8).transpose().map_err(
            |_| "Its settings file could not be read, so nothing was changed.",
        )?)
    }

    /// Replaces the file, or creates it, only while it still holds what was read.
    pub(super) fn write(&self, bytes: &[u8]) -> Result<()> {
        publish(&self.path, bytes, self.mode, || {
            let now = match read(&self.path) {
                Ok(bytes) => Some(bytes),
                Err(error) if missing(error.as_ref()) => None,
                Err(error) => return Err(error),
            };
            if now == self.bytes {
                Ok(())
            } else {
                Err("Its settings file changed at the same moment. Try again.".into())
            }
        })
    }

    pub(super) fn delete(&self) -> Result<()> {
        Ok(fs::remove_file(&self.path)?)
    }
}

fn missing(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|error| error.kind() == ErrorKind::NotFound)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(SETTINGS_MAX + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > SETTINGS_MAX {
        return Err("Its settings file is larger than metldr edits.".into());
    }
    Ok(bytes)
}

/// The permissions of a file or folder that belongs to this user, and to nobody else.
fn own(path: &Path) -> Result<u32> {
    let metadata = path.metadata()?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err("Its settings are not an ordinary file.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err("Its settings file belongs to another user or is managed by the system.".into());
        }
        Ok(metadata.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    Err("connecting an app is not available on this system".into())
}

/// Writes `bytes` beside `path` and renames them into place once `ready` agrees.
pub(super) fn publish(path: &Path, bytes: &[u8], mode: u32, ready: impl FnOnce() -> Result<()>) -> Result<()> {
    let folder = path.parent().ok_or("file has no folder")?;
    let mut name = [0; 8];
    getrandom::fill(&mut name)?;
    let incoming = folder.join(format!(".metldr-{:016x}", u64::from_ne_bytes(name)));
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&incoming)?;
    let written = (|| {
        file.write_all(bytes)?;
        #[cfg(unix)]
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
        #[cfg(not(unix))]
        let _ = mode;
        file.sync_all()?;
        ready()?;
        Ok(fs::rename(&incoming, path)?)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&incoming);
    } else if let Ok(folder) = fs::File::open(folder) {
        // The file is in place already; this only makes the new name outlast a power cut.
        let _ = folder.sync_all();
    }
    written
}
