//! `metldr-companion install` and `uninstall`: one command registers the companion with every
//! installed Chromium browser for one extension, so a fresh checkout reaches a working panel.

use crate::Result;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const HOST: &str = "io.metldr.first_flow";

/// Chrome derives an unpacked extension's id from its absolute path: the first 32 hex digits
/// of SHA-256, each digit mapped to `a` to `p`.
fn unpacked_id(directory: &Path) -> Result<String> {
    let path = directory
        .canonicalize()
        .ok()
        .filter(|path| path.join("manifest.json").is_file())
        .ok_or_else(|| format!("{} is not an extension id or unpacked extension", directory.display()))?;
    let digest = Sha256::digest(path.as_os_str().as_encoded_bytes());
    Ok(digest
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 15])
        .take(32)
        .map(|digit| char::from(b'a' + digit))
        .collect())
}

fn extension_id(value: &str) -> Result<String> {
    if value.len() == 32 && value.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
        return Ok(value.into());
    }
    unpacked_id(Path::new(value))
}

fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| "HOME is not an absolute path".into())
}

fn data_root() -> Result<PathBuf> {
    match std::env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
        Some(path) if path.is_absolute() => Ok(path.join("metldr")),
        _ => Ok(home()?.join(".local/share/metldr")),
    }
}

/// Native messaging host directories of the browsers found on this machine.
fn browser_hosts() -> Result<Vec<(&'static str, PathBuf)>> {
    let home = home()?;
    if cfg!(target_os = "macos") {
        return Ok(mac_hosts(&home, Path::new("/Applications")));
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let browsers = [
        ("Chrome", "google-chrome"),
        ("Chromium", "chromium"),
        ("Brave", "BraveSoftware/Brave-Browser"),
        #[cfg(target_os = "linux")]
        ("Brave Origin", "BraveSoftware/Brave-Origin"),
        ("Edge", "microsoft-edge"),
    ];
    Ok(hosts_in(&config, &browsers, |_| false))
}

/// Look for browsers before first launch. Profiles also cover moved apps and let uninstall
/// find a registration after the browser itself has been removed.
fn mac_hosts(home: &Path, system: &Path) -> Vec<(&'static str, PathBuf)> {
    let user = home.join("Applications");
    let browsers = [
        ("Google Chrome", "Google/Chrome"),
        ("Chromium", "Chromium"),
        ("Brave Browser", "BraveSoftware/Brave-Browser"),
        ("Microsoft Edge", "Microsoft Edge"),
    ];
    hosts_in(&home.join("Library/Application Support"), &browsers, |app| {
        let binary = format!("{app}.app/Contents/MacOS/{app}");
        system.join(&binary).is_file() || user.join(binary).is_file()
    })
}

fn hosts_in(
    config: &Path,
    browsers: &[(&'static str, &str)],
    installed: impl Fn(&str) -> bool,
) -> Vec<(&'static str, PathBuf)> {
    const HOSTS: &str = "NativeMessagingHosts";
    let base = config.as_os_str().len() + HOSTS.len() + 2;
    let mut found = Vec::with_capacity(browsers.len());
    for &(name, dir) in browsers {
        let mut hosts = PathBuf::with_capacity(base + dir.len());
        hosts.push(config);
        hosts.push(dir);
        if hosts.is_dir() || installed(name) {
            hosts.push(HOSTS);
            found.push((name, hosts));
        }
    }
    found
}

/// Prepare every replacement before publishing any of them. A failed write in a browser
/// folder must not displace the working companion or its rollback copy.
struct Replacement {
    temporary: PathBuf,
    path: PathBuf,
}

impl Replacement {
    fn stage(path: PathBuf, bytes: &[u8], mode: u32) -> Result<Self> {
        let temporary = path.with_extension(format!("{:016x}.tmp", getrandom::u64()?));
        let mut options = fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temporary)?;
        let staged = Self { temporary, path };
        file.write_all(bytes)?;
        #[cfg(unix)]
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
        file.sync_all()?;
        Ok(staged)
    }

    fn publish(mut self) -> Result<()> {
        fs::rename(&self.temporary, &self.path)?;
        self.temporary.clear();
        Ok(())
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        if !self.temporary.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.temporary);
        }
    }
}

/// Skip identical files only if they still have the required permissions. Never follow
/// a link or silently discard an unreadable installed companion.
fn prepare(
    files: &mut Vec<Replacement>,
    path: PathBuf,
    bytes: &[u8],
    mode: u32,
    backup: Option<PathBuf>,
) -> Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if !meta.is_file() => return Err(format!("{} is not a regular file", path.display()).into()),
        Ok(meta) if backup.is_some() || meta.len() == bytes.len() as u64 => {
            let installed = fs::read(&path)?;
            if installed == bytes {
                #[cfg(unix)]
                if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o7777 == mode {
                    return Ok(());
                }
            } else if let Some(previous) = backup {
                files.push(Replacement::stage(previous, &installed, mode)?);
            }
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    files.push(Replacement::stage(path, bytes, mode)?);
    Ok(())
}

const BINARY: &str = "metldr-companion";
/// The companion an update replaced, kept so `rollback` can bring it back.
const PREVIOUS: &str = "metldr-companion.previous";

fn install(extension: &str) -> Result<()> {
    let browsers = browser_hosts()?;
    if browsers.is_empty() {
        return Err("no Chrome, Chromium, Brave or Edge profile found".into());
    }
    let id = extension_id(extension)?;
    let current = std::env::current_exe()?.canonicalize()?;
    install_at(&data_root()?, &browsers, &current, &id)
}

/// Installs the companion at `current` under `root` for extension `id` and registers it with
/// each browser in `browsers`. A different companion already there is kept for `rollback`.
fn install_at(root: &Path, browsers: &[(&str, PathBuf)], current: &Path, id: &str) -> Result<()> {
    let origin = format!("chrome-extension://{id}/");
    let bin = root.join("bin");
    let state = root.join("state");
    fs::create_dir_all(&bin)?;
    super::private_folder(&state)?;
    let executable = bin.join(BINARY);
    let mut files = Vec::with_capacity(browsers.len() + 3);
    if current != executable {
        prepare(&mut files, executable.clone(), &fs::read(current)?, 0o755, Some(bin.join(PREVIOUS)))?;
    }
    let config = json!({"schema":1,"extension_origin":origin,"state_root":state});
    prepare(&mut files, bin.join("metldr-companion.json"), &serde_json::to_vec_pretty(&config)?, 0o600, None)?;
    let manifest = serde_json::to_vec_pretty(&json!({
        "name": HOST, "description": "metldr companion", "path": executable,
        "type": "stdio", "allowed_origins": [origin],
    }))?;
    let filename = format!("{HOST}.json");
    for (_, hosts) in browsers {
        fs::create_dir_all(hosts)?;
        prepare(&mut files, hosts.join(&filename), &manifest, 0o644, None)?;
    }
    for file in files {
        file.publish()?;
    }
    for (name, _) in browsers {
        println!("registered with {name}");
    }
    println!("extension {id}\ncompanion {}", executable.display());
    Ok(())
}

/// A single exchange keeps both builds even if rollback is interrupted or unsupported.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn rollback_at(root: &Path) -> Result<()> {
    use rustix::fs::{AtFlags, FileType, RenameFlags, renameat_with, statat};

    let bin = root.join("bin");
    let directory = fs::File::open(&bin)?;
    for name in [PREVIOUS, BINARY] {
        let meta = match statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) {
            Err(rustix::io::Errno::NOENT) if name == PREVIOUS => {
                return Err("no earlier companion is kept to roll back to".into());
            }
            result => result?,
        };
        if FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile
            || meta.st_uid != rustix::process::geteuid().as_raw()
            || meta.st_mode & 0o7777 != 0o755
        {
            return Err(format!("{name} must be an owned regular executable with mode 0755").into());
        }
    }
    renameat_with(&directory, PREVIOUS, &directory, BINARY, RenameFlags::EXCHANGE)?;
    println!("restored the earlier companion in {}", bin.display());
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn rollback_at(_: &Path) -> Result<()> {
    Err("atomic rollback is unavailable on this platform".into())
}

/// Removes the registrations that point at this installation; saved history stays.
fn uninstall() -> Result<()> {
    let root = data_root()?;
    for (app, result) in crate::apps::disconnect_all(&root.join("state/apps")) {
        match result {
            Ok(()) => println!("disconnected {app}"),
            Err(error) => println!("could not disconnect {app}: {error}"),
        }
    }
    uninstall_at(&root, &browser_hosts()?)
}

fn uninstall_at(root: &Path, browsers: &[(&str, PathBuf)]) -> Result<()> {
    let bin = root.join("bin");
    let executable = json!(bin.join(BINARY));
    let filename = format!("{HOST}.json");
    for (name, hosts) in browsers {
        let path = hosts.join(&filename);
        let ours = super::config::read_bounded(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .is_some_and(|manifest| manifest["name"] == HOST && manifest["path"] == executable);
        if ours {
            fs::remove_file(path)?;
            println!("unregistered from {name}");
        }
    }
    for file in [BINARY, PREVIOUS, "metldr-companion.json"] {
        match fs::remove_file(bin.join(file)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    println!("saved history kept in {}", root.join("state").display());
    Ok(())
}

/// Handles `install <extension id or unpacked directory>`, `rollback` and `uninstall`; `None`
/// for any other arguments, which belong to the browser.
pub(crate) fn command(args: &[String]) -> Option<Result<()>> {
    match args {
        [command, extension] if command == "install" => Some(install(extension)),
        [command] if command == "uninstall" => Some(uninstall()),
        [command] if command == "rollback" => Some(data_root().and_then(|root| rollback_at(&root))),
        [command, ..] if ["install", "uninstall", "rollback"].contains(&command.as_str()) => Some(Err(
            "usage: metldr-companion install <extension id or unpacked directory> | rollback | uninstall"
                .into(),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod checks {
    #[test]
    fn unpacked_ids_follow_chrome_and_ids_pass_through() {
        let directory = std::env::temp_dir().join(format!("metldr-unpacked-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("manifest.json"), "{}").unwrap();
        let id = super::unpacked_id(&directory).unwrap();
        assert!(id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b)));
        assert_eq!(super::extension_id(&id).unwrap(), id);
        std::fs::remove_dir_all(directory).unwrap();
        assert!(super::extension_id("/no/such/extension").is_err());
    }

    #[test]
    fn mac_bundles_and_existing_profiles_register_once() -> crate::Result<()> {
        use std::fs;
        let home = std::env::temp_dir().join(format!("metldr-mac-{}", std::process::id()));
        let system = home.join("System Applications");
        let profiles = home.join("Library/Application Support");
        let find = || super::mac_hosts(&home, &system);
        fs::create_dir_all(system.join("Chromium.app"))?;
        assert!(find().is_empty());
        for (dir, name) in [(system.clone(), "Google Chrome"), (home.join("Applications"), "Microsoft Edge")] {
            let folder = dir.join(format!("{name}.app/Contents/MacOS"));
            fs::create_dir_all(&folder)?;
            fs::write(folder.join(name), b"browser")?;
        }
        fs::create_dir_all(profiles.join("BraveSoftware/Brave-Browser"))?;
        let root = home.join("data");
        let build = home.join("build");
        fs::write(&build, b"companion")?;
        super::install_at(&root, &find(), &build, &"a".repeat(32))?;
        assert_eq!(find().len(), 3);
        fs::remove_dir_all(&system)?;
        let host = |dir: &str| profiles.join(dir).join("NativeMessagingHosts/io.metldr.first_flow.json");
        let edge = host("Microsoft Edge");
        let manifest: serde_json::Value = serde_json::from_slice(&fs::read(&edge)?)?;
        assert_eq!(manifest["allowed_origins"], serde_json::json!(["chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/"]));
        assert_eq!(manifest["path"], serde_json::json!(root.join("bin/metldr-companion")));
        fs::write(&edge, r#"{"name":"io.metldr.first_flow","path":"/other"}"#)?;
        super::uninstall_at(&root, &find())?;
        assert!(edge.is_file() && !host("Google/Chrome").exists() && !host("BraveSoftware/Brave-Browser").exists());
        fs::remove_dir_all(home)?;
        Ok(())
    }

    /// Install, an update over it, rollback twice and uninstall, in a private directory.
    #[test]
    fn update_keeps_the_earlier_companion_for_rollback() {
        let base = std::env::temp_dir().join(format!("metldr-lifecycle-{}", std::process::id()));
        let (root, hosts) = (base.join("data"), base.join("chrome/NativeMessagingHosts"));
        std::fs::create_dir_all(&base).unwrap();
        let (first, second) = (base.join("first"), base.join("second"));
        std::fs::write(&first, b"companion 1").unwrap();
        std::fs::write(&second, b"companion 2").unwrap();
        let browsers = [("Chrome", hosts.clone())];
        let id = "a".repeat(32);
        let installed = || std::fs::read(root.join("bin/metldr-companion")).unwrap();
        let kept = || std::fs::read(root.join("bin/metldr-companion.previous")).ok();

        super::install_at(&root, &browsers, &first, &id).unwrap();
        assert_eq!((installed(), kept()), (b"companion 1".to_vec(), None));
        assert!(super::rollback_at(&root).is_err(), "nothing to roll back to yet");
        super::install_at(&root, &browsers, &first, &id).unwrap();
        assert_eq!(kept(), None, "the same companion again keeps nothing");
        super::install_at(&root, &browsers, &second, &id).unwrap();
        assert_eq!((installed(), kept()), (b"companion 2".to_vec(), Some(b"companion 1".to_vec())));
        let blocked = [browsers[0].clone(), ("Edge", first.join("NativeMessagingHosts"))];
        assert!(super::install_at(&root, &blocked, &first, &"b".repeat(32)).is_err());
        assert_eq!((installed(), kept()), (b"companion 2".to_vec(), Some(b"companion 1".to_vec())));
        super::rollback_at(&root).unwrap();
        assert_eq!((installed(), kept()), (b"companion 1".to_vec(), Some(b"companion 2".to_vec())));
        super::rollback_at(&root).unwrap();
        assert_eq!(installed(), b"companion 2".to_vec());
        let manifest = hosts.join("io.metldr.first_flow.json");
        assert!(manifest.is_file());
        super::uninstall_at(&root, &browsers).unwrap();
        assert!(!manifest.exists() && !root.join("bin/metldr-companion").exists() && kept().is_none());
        assert!(root.join("state").is_dir(), "saved history stays");
        std::fs::remove_dir_all(base).unwrap();
    }
}
