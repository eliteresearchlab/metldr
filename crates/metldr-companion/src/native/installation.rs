use crate::{Result, WIRE_VERSION, wire};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Installation {
    schema: u8,
    extension_origin: String,
    state_root: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Greeting {
    v: u8,
    kind: String,
    key: String,
}

struct ProfileKey([u8; 32]);

impl ProfileKey {
    fn decode(bytes: &[u8]) -> Result<Self> {
        let greeting: Greeting =
            serde_json::from_slice(bytes).map_err(|_| "invalid native profile greeting")?;
        if greeting.v != WIRE_VERSION
            || greeting.kind != "profile"
            || greeting.key.len() != 64
            || !greeting
                .key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("invalid native profile greeting".into());
        }
        let mut key = [0; 32];
        for (byte, pair) in key.iter_mut().zip(greeting.key.as_bytes().chunks_exact(2)) {
            let pair = std::str::from_utf8(pair)?;
            *byte = u8::from_str_radix(pair, 16)?;
        }
        Ok(Self(key))
    }

    fn state_path(&self, root: &Path, origin: &str) -> Result<PathBuf> {
        let mut hash = Sha256::new();
        hash.update(b"metldr-native-profile-v1\0");
        hash.update(origin.as_bytes());
        hash.update([0]);
        hash.update(self.0);
        let path = root.join(format!("{:x}", hash.finalize()));
        match fs::symlink_metadata(&path) {
            Ok(_) => private_directory(&path)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        Ok(path)
    }
}

fn private_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !path.is_absolute() || !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("native state root must be a private absolute directory".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.permissions().mode() & 0o077 != 0
        {
            return Err("native state directory is not owned and private".into());
        }
    }
    #[cfg(not(unix))]
    return Err("installed state permissions require native platform verification".into());
    Ok(())
}

/// The private folder for connected apps, beside the saved chats of an installed companion.
pub(crate) fn apps_root() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?.canonicalize().ok()?;
    let config = Installation::read(&executable).ok()?;
    Some(config.state_root.join("apps"))
}

/// Makes `path` when it is missing and requires that only this user can open it.
pub(crate) fn private_folder(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        match fs::DirBuilder::new().mode(0o700).create(path) {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error.into()),
            _ => {}
        }
    }
    private_directory(path)
}

impl Installation {
    fn load(executable: &Path, actual: &str) -> Result<Self> {
        let config = Self::read(executable)?;
        if config.extension_origin != actual || !super::config::valid_extension_origin(actual) {
            return Err("extension origin not authorized by installed configuration".into());
        }
        Ok(config)
    }

    fn read(executable: &Path) -> Result<Self> {
        let path = executable.with_file_name("metldr-companion.json");
        let config: Self = serde_json::from_slice(&super::config::read_installed(&path)?)
            .map_err(|_| "invalid installed companion configuration")?;
        if config.schema != 1 {
            return Err("invalid installed companion configuration".into());
        }
        private_directory(&config.state_root)?;
        Ok(Self {
            state_root: config.state_root.canonicalize()?,
            ..config
        })
    }
}

pub(super) fn select_state(actual: &str) -> Result<PathBuf> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let config = Installation::load(&executable, actual)?;
    wire::write_frame(
        &mut std::io::stdout().lock(),
        &json!({"v":WIRE_VERSION,"kind":"profile_required"}),
    )?;
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let greeting = wire::read_raw(&mut std::io::stdin().lock(), 256);
        let _ = tx.send(greeting);
    });
    let frame = rx
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| "native profile selection timed out")??
        .ok_or("native profile selection disconnected")?;
    ProfileKey::decode(&frame)?.state_path(&config.state_root, &config.extension_origin)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn greeting(key: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"v":crate::WIRE_VERSION,"kind":"profile","key":key})).unwrap()
    }

    #[test]
    fn only_the_installed_config_refuses_links() -> Result<()> {
        use crate::native::config::{read_bounded, read_installed};
        let dir = std::env::temp_dir().join(format!("metldr-config-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let config = dir.join("metldr-companion.json");
        let link = dir.join("personal.json");
        fs::write(&config, [b' '; crate::CONFIG_MAX])?;
        symlink(&config, &link)?;
        assert_eq!(read_bounded(&link)?, read_installed(&config)?);
        assert!(read_installed(&link).is_err() && read_installed(&dir).is_err());
        fs::write(&config, [b' '; crate::CONFIG_MAX + 1])?;
        assert!(read_bounded(&link).is_err() && read_installed(&config).is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn profile_stores_stay_separate_and_reopen_under_one_writer() -> Result<()> {
        use crate::history::History;
        let root = std::env::temp_dir().join(format!(
            "metldr-profile-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        fs::create_dir(&root)?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        private_directory(&root)?;
        let origin = "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/";
        let a = ProfileKey::decode(&greeting(&"01".repeat(32)))?;
        let b = ProfileKey::decode(&greeting(&"02".repeat(32)))?;
        let path_a = a.state_path(&root, origin)?;
        let path_b = b.state_path(&root, origin)?;
        assert_ne!(path_a, path_b);
        {
            let (_disk_b, history_b) = History::load(path_b)?;
            let first = {
                let (_disk_a, history_a) = History::load(path_a.clone())?;
                assert!(History::load(path_a.clone()).is_err());
                history_a.selection()?
            };
            assert_ne!(first.store, history_b.selection()?.store);
            let (_disk, restored) = History::load(a.state_path(&root, origin)?)?;
            assert_eq!(restored.selection()?, first);
        }
        fs::remove_dir_all(&path_a)?;
        symlink(&root, &path_a)?;
        assert!(a.state_path(&root, origin).is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn profile_greeting_accepts_only_the_bounded_canonical_shape() {
        assert!(ProfileKey::decode(&greeting(&"ab".repeat(32))).is_ok());
        for key in ["../state".to_owned(), "A0".repeat(32), "ab".repeat(31)] {
            assert!(ProfileKey::decode(&greeting(&key)).is_err());
        }
        for bytes in [
            br#"{"v":6,"command":{"op":"view"},"request":"early"}"#.as_slice(),
            br#"{"v":6,"kind":"profile","key":"bad"}"#.as_slice(),
            br#"{"v":6,"kind":"profile","key":"bad","path":"/elsewhere"}"#.as_slice(),
        ] {
            assert!(ProfileKey::decode(bytes).is_err());
        }
    }
}
