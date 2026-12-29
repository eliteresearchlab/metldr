use crate::{Result, WIRE_VERSION, wire};
#[cfg(target_os = "linux")]
use super::install::update;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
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
struct Greeting<'a> {
    v: u8,
    #[serde(borrow)]
    kind: Cow<'a, str>,
    key: ProfileKey,
    #[cfg(target_os = "linux")]
    #[serde(default, deserialize_with = "update::release")]
    release: Option<update::Release>,
}

impl<'a> Greeting<'a> {
    fn decode(bytes: &'a [u8], updates: bool) -> Result<Self> {
        if updates && !bytes.trim_ascii_start().starts_with(b"{") {
            return Err("invalid native profile greeting".into());
        }
        let greeting: Self =
            serde_json::from_slice(bytes).map_err(|_| "invalid native profile greeting")?;
        if greeting.v != WIRE_VERSION || greeting.kind != "profile" {
            return Err("invalid native profile greeting".into());
        }
        #[cfg(target_os = "linux")]
        if !updates && greeting.release.is_some() {
            return Err("invalid native profile greeting".into());
        }
        Ok(greeting)
    }
}

struct ProfileKey([u8; 32]);

impl<'de> Deserialize<'de> for ProfileKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Hex<'a>(#[serde(borrow)] Cow<'a, str>);
        let Hex(value) = Hex::deserialize(d)?;
        decode_hex(&value).map(Self).ok_or_else(|| serde::de::Error::custom("invalid profile key"))
    }
}

pub(super) fn decode_hex(value: &str) -> Option<[u8; 32]> {
    fn digit(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        }
    }
    let bytes: &[u8; 64] = value.as_bytes().try_into().ok()?;
    let mut key = [0; 32];
    for (out, pair) in key.iter_mut().zip(bytes.chunks_exact(2)) {
        *out = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(key)
}

impl ProfileKey {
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

#[cfg(target_os = "linux")]
pub(super) fn update_origin(executable: &Path, state: &Path) -> Result<String> {
    let config = Installation::read(executable)?;
    if config.state_root != state || !super::config::valid_extension_origin(&config.extension_origin) {
        return Err("invalid update installation".into());
    }
    Ok(config.extension_origin)
}

pub(super) fn select_state(actual: &str) -> Result<PathBuf> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let config = Installation::load(&executable, actual)?;
    #[cfg(target_os = "linux")]
    let consent = update::enabled(&executable, actual);
    #[cfg(target_os = "linux")]
    let updates = consent.is_some();
    #[cfg(not(target_os = "linux"))]
    let updates = false;
    let mut request = json!({"v":WIRE_VERSION,"kind":"profile_required"});
    if updates {
        request["updates"] = true.into();
    }
    wire::write_frame(&mut std::io::stdout().lock(), &request)?;
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let greeting = wire::read_raw(&mut std::io::stdin().lock(), if updates { 512 } else { 256 });
        let _ = tx.send(greeting);
    });
    let frame = rx
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| "native profile selection timed out")??
        .ok_or("native profile selection disconnected")?;
    let greeting = Greeting::decode(&frame, updates)?;
    let path = greeting.key.state_path(&config.state_root, &config.extension_origin)?;
    #[cfg(target_os = "linux")]
    if let (Some(consent), Some(release)) = (consent, greeting.release) {
        consent.start(release);
    }
    Ok(path)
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
        let a = Greeting::decode(&greeting(&"01".repeat(32)), false)?.key;
        let b = Greeting::decode(&greeting(&"02".repeat(32)), false)?.key;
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
        let bytes = greeting(&"ab".repeat(32));
        let plain = Greeting::decode(&bytes, false).unwrap();
        assert!(matches!(plain.kind, Cow::Borrowed("profile")));
        let escaped = std::str::from_utf8(&bytes).unwrap()
            .replace("profile", r"pro\u0066ile").replacen("ab", r"\u0061b", 1);
        assert_eq!(Greeting::decode(escaped.as_bytes(), false).unwrap().key.0, [0xab; 32]);
        for key in ["../state".to_owned(), "A0".repeat(32), "ab".repeat(31), "é".repeat(32)] {
            assert!(Greeting::decode(&greeting(&key), false).is_err());
        }
        for bytes in [
            br#"{"v":6,"command":{"op":"view"},"request":"early"}"#.as_slice(),
            br#"{"v":6,"kind":"profile","key":"bad"}"#.as_slice(),
            br#"{"v":6,"kind":"profile","key":"bad","path":"/elsewhere"}"#.as_slice(),
        ] {
            assert!(Greeting::decode(bytes, false).is_err());
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn release_requires_consent_and_an_exact_record() -> Result<()> {
        let mut frame: serde_json::Value = serde_json::from_slice(&greeting(&"ab".repeat(32)))?;
        frame["release"] = json!({"version":"0.8.1","target":"x86_64-unknown-linux-gnu",
            "wire":WIRE_VERSION,"bytes":123,"sha256":"ab".repeat(32)});
        let bytes = serde_json::to_vec(&frame)?;
        assert!(bytes.len() <= 512 && Greeting::decode(&bytes, true).is_ok());
        assert!(Greeting::decode(&bytes, false).is_err());
        frame["release"]["url"] = "https://example.invalid/".into();
        assert!(Greeting::decode(&serde_json::to_vec(&frame)?, true).is_err());
        frame["release"] = json!(["0.8.1","x86_64-unknown-linux-gnu",WIRE_VERSION,123,"ab".repeat(32)]);
        assert!(Greeting::decode(&serde_json::to_vec(&frame)?, true).is_err());
        frame["release"] = serde_json::Value::Null;
        assert!(Greeting::decode(&serde_json::to_vec(&frame)?, false).is_err());
        Ok(())
    }
}
