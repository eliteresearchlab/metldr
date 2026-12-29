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
#[cfg(target_os = "linux")]
pub(super) mod update;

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
    update: bool,
}

impl Replacement {
    fn stage(path: PathBuf, bytes: &[u8], mode: u32, update: bool) -> Result<Self> {
        let temporary = path.with_extension(format!("{:016x}.tmp", getrandom::u64()?));
        let mut options = fs::File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temporary)?;
        let staged = Self { temporary, path, update };
        file.write_all(bytes)?;
        #[cfg(unix)]
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
        file.sync_all()?;
        Ok(staged)
    }

    fn publish(mut self) -> Result<()> {
        if self.update {
            self.update_binary()?;
        } else {
            fs::rename(&self.temporary, &self.path)?;
        }
        self.temporary.clear();
        Ok(())
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn update_binary(&self) -> Result<()> {
        let bin = fs::File::open(self.path.parent().ok_or("missing bin folder")?)?;
        let previous = self.path.with_file_name(PREVIOUS);
        match backup_state(&bin)? {
            // On the first update there is no older version to preserve. A retry after
            // interruption can find the two names still pointing at the same executable.
            Backup::Missing => {
                fs::hard_link(&self.path, &previous)?;
                if let Err(error) = fs::rename(&self.temporary, &self.path) {
                    fs::remove_file(previous)?;
                    return Err(error.into());
                }
            }
            Backup::Same => fs::rename(&self.temporary, &self.path)?,
            Backup::Earlier => {
                exchange(&bin, &self.temporary)?;
                self.keep_displaced(&previous)?;
            }
        }
        Ok(())
    }

    /// The earlier backup stays available until the displaced executable takes its place.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn keep_displaced(&self, previous: &Path) -> Result<()> {
        if let Err(error) = fs::rename(&self.temporary, previous) {
            fs::rename(&self.temporary, &self.path)?;
            return Err(error.into());
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn update_binary(&self) -> Result<()> {
        Err("atomic companion update is unavailable on this platform".into())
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
    binary: bool,
) -> Result<()> {
    let update = match path.symlink_metadata() {
        Ok(meta) if !meta.is_file() => return Err(format!("{} is not a regular file", path.display()).into()),
        Ok(meta) if binary || meta.len() == bytes.len() as u64 => {
            let installed = fs::read(&path)?;
            if installed == bytes {
                #[cfg(unix)]
                if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o7777 == mode {
                    return Ok(());
                }
                false
            } else {
                binary
            }
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => false,
    };
    files.push(Replacement::stage(path, bytes, mode, update)?);
    Ok(())
}

const BINARY: &str = "metldr-companion";
/// The companion an update replaced, kept so `rollback` can bring it back.
const PREVIOUS: &str = "metldr-companion.previous";

/// The installation root outlives both executable names and can still hold app connections
/// after the bin folder is gone.
fn lock_root(root: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::File::options();
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags((OFlags::DIRECTORY | OFlags::NOFOLLOW).bits() as i32);
    }
    let directory = options.read(true).open(root)?;
    directory.try_lock()?;
    if root.join("bin").is_symlink() {
        return Err(std::io::Error::other("the companion bin folder cannot be a link"));
    }
    Ok(directory)
}

// A group-writable umask must not grant other users access to installed executables.
fn install_directory(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(path)?;
    Ok(())
}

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
    install_directory(root)?;
    let _lock = lock_root(root)?;
    install_directory(&bin)?;
    super::private_folder(&state)?;
    let executable = bin.join(BINARY);
    let mut files = Vec::with_capacity(browsers.len() + 2);
    if current != executable {
        prepare(&mut files, executable.clone(), &fs::read(current)?, 0o755, true)?;
    }
    let config = json!({"schema":1,"extension_origin":origin,"state_root":state});
    let config_path = bin.join("metldr-companion.json");
    prepare(&mut files, config_path.clone(), &serde_json::to_vec_pretty(&config)?, 0o600, false)?;
    let manifest = serde_json::to_vec_pretty(&json!({
        "name": HOST, "description": "metldr companion", "path": executable,
        "type": "stdio", "allowed_origins": [origin],
    }))?;
    let filename = format!("{HOST}.json");
    for (_, hosts) in browsers {
        fs::create_dir_all(hosts)?;
        prepare(&mut files, hosts.join(&filename), &manifest, 0o644, false)?;
    }
    // Re-registering for another extension must not transfer permission, even on interruption.
    #[cfg(target_os = "linux")]
    if files.iter().any(|file| file.path == config_path) {
        update::clear(&bin)?;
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

#[cfg(any(target_os = "macos", target_os = "linux"))]
enum Backup {
    Missing,
    Same,
    Earlier,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn backup_state(directory: &fs::File) -> Result<Backup> {
    use rustix::fs::{AtFlags, FileType, statat};
    let current = statat(directory, BINARY, AtFlags::SYMLINK_NOFOLLOW)?;
    let previous = match statat(directory, PREVIOUS, AtFlags::SYMLINK_NOFOLLOW) {
        Err(rustix::io::Errno::NOENT) => None,
        result => Some(result?),
    };
    let same = previous.as_ref().is_some_and(|p| p.st_dev == current.st_dev && p.st_ino == current.st_ino);
    let links = if same { 2 } else { 1 };
    for (name, meta) in [(BINARY, Some(&current)), (PREVIOUS, previous.as_ref())] {
        let Some(meta) = meta else { continue };
        if FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile
            || meta.st_uid != rustix::process::geteuid().as_raw()
            || meta.st_mode & 0o7777 != 0o755
            || meta.st_nlink != links
        {
            return Err(format!("{name} must be an owned regular executable with mode 0755 and no outside links").into());
        }
    }
    Ok(match previous {
        None => Backup::Missing,
        Some(_) if same => Backup::Same,
        Some(_) => Backup::Earlier,
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn exchange(directory: &fs::File, other: &Path) -> Result<()> {
    use rustix::fs::{RenameFlags, renameat_with};
    let name = other.file_name().ok_or("missing companion filename")?;
    renameat_with(directory, name, directory, BINARY, RenameFlags::EXCHANGE)?;
    Ok(())
}

/// A single exchange keeps both builds even if rollback is interrupted or unsupported.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn rollback_at(root: &Path) -> Result<()> {
    let _lock = lock_root(root)?;
    let bin = root.join("bin");
    let directory = fs::File::open(&bin)?;
    if !matches!(backup_state(&directory)?, Backup::Earlier) {
        return Err("no earlier companion is kept to roll back to".into());
    }
    #[cfg(target_os = "linux")]
    update::clear(&bin)?;
    exchange(&directory, Path::new(PREVIOUS))?;
    println!("restored the earlier companion in {}", bin.display());
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn rollback_at(_: &Path) -> Result<()> {
    Err("atomic rollback is unavailable on this platform".into())
}

/// Removes the registrations that point at this installation; saved history stays.
fn uninstall() -> Result<()> {
    uninstall_at(&data_root()?, &browser_hosts()?)
}

fn uninstall_at(root: &Path, browsers: &[(&str, PathBuf)]) -> Result<()> {
    let bin = root.join("bin");
    let _lock = match lock_root(root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return unregister(&bin, browsers),
        result => result?,
    };
    #[cfg(target_os = "linux")]
    update::clear(&bin)?;
    for (app, result) in crate::apps::disconnect_all(&root.join("state/apps")) {
        match result {
            Ok(()) => println!("disconnected {app}"),
            Err(error) => println!("could not disconnect {app}: {error}"),
        }
    }
    unregister(&bin, browsers)?;
    for file in [BINARY, PREVIOUS, "metldr-companion.json"] {
        match fs::remove_file(bin.join(file)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    println!("saved history kept in {}", root.join("state").display());
    Ok(())
}

fn unregister(bin: &Path, browsers: &[(&str, PathBuf)]) -> Result<()> {
    let executable = json!(bin.join(BINARY));
    let filename = format!("{HOST}.json");
    for (name, hosts) in browsers {
        let path = hosts.join(&filename);
        let ours = super::config::read_installed(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .is_some_and(|manifest| manifest["name"] == HOST && manifest["path"] == executable);
        if ours {
            fs::remove_file(path)?;
            println!("unregistered from {name}");
        }
    }
    Ok(())
}

/// Handle installation and release commands before opening the native messaging stream.
pub(crate) fn command(args: &[String]) -> Option<Result<()>> {
    match args {
        #[cfg(target_os = "linux")]
        [command] if command == "release-record" => Some(update::release_record()),
        #[cfg(target_os = "linux")]
        [command, rest @ ..] if command == "updates" => Some(update::command(rest)),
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
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn update_keeps_the_earlier_companion_for_rollback() {
        use std::{fs, os::unix::fs::{MetadataExt, PermissionsExt, symlink}};
        let base = std::env::temp_dir().join(format!("metldr-lifecycle-{}", std::process::id()));
        let (root, hosts) = (base.join("data"), base.join("chrome/NativeMessagingHosts"));
        fs::create_dir_all(&base).unwrap();
        let (first, second) = (base.join("first"), base.join("second"));
        fs::write(&first, b"companion 1").unwrap();
        fs::write(&second, b"companion 2").unwrap();
        let browsers = [("Chrome", hosts.clone())];
        let id = "a".repeat(32);
        let bin = root.join("bin");
        let binary = bin.join(super::BINARY);
        let previous = bin.join(super::PREVIOUS);
        let installed = || fs::read(&binary).unwrap();
        let kept = || fs::read(&previous).ok();
        let versions = || (installed(), kept());
        let install = |path: &std::path::Path| super::install_at(&root, &browsers, path, &id);

        super::uninstall_at(&root, &browsers).unwrap();
        assert!(!root.exists());
        install(&first).unwrap();
        assert_eq!(versions(), (b"companion 1".to_vec(), None));
        assert!(super::rollback_at(&root).is_err(), "nothing to roll back to yet");
        install(&first).unwrap();
        assert_eq!(kept(), None, "the same companion again keeps nothing");
        let first_inode = fs::metadata(&binary).unwrap().ino();
        install(&second).unwrap();
        assert_eq!(fs::metadata(&previous).unwrap().ino(), first_inode);
        let updated = versions();
        assert_eq!(updated, (b"companion 2".to_vec(), Some(b"companion 1".to_vec())));

        let apps = root.join("state/apps");
        fs::create_dir(&apps).unwrap();
        let receipt = apps.join("cursor.json");
        let saved = serde_json::json!({
            "config": base.join("missing/settings.json"), "written": "", "created": false,
            "profile": "fixture", "key": "fixture", "allowed": true
        }).to_string();
        fs::write(&receipt, &saved).unwrap();
        let guard = fs::File::open(&root).unwrap();
        guard.try_lock().unwrap();
        assert!(install(&first).is_err());
        assert!(super::rollback_at(&root).is_err());
        assert!(super::uninstall_at(&root, &browsers).is_err());
        assert_eq!(fs::read_to_string(&receipt).unwrap(), saved);
        assert_eq!(versions(), updated);
        drop(guard);

        let blocked = [browsers[0].clone(), ("Edge", first.join("NativeMessagingHosts"))];
        assert!(super::install_at(&root, &blocked, &first, &"b".repeat(32)).is_err());
        assert_eq!(versions(), updated);

        super::rollback_at(&root).unwrap();
        assert_eq!(versions(), (b"companion 1".to_vec(), Some(b"companion 2".to_vec())));
        super::rollback_at(&root).unwrap();
        assert_eq!(versions(), updated);

        let third = base.join("third");
        fs::write(&third, b"companion 3").unwrap();
        let old_inode = fs::metadata(&binary).unwrap().ino();
        let mut files = Vec::new();
        super::prepare(&mut files, binary.clone(), &fs::read(&third).unwrap(), 0o755, true).unwrap();
        let staged = files.pop().unwrap();
        assert_eq!(versions(), updated);
        super::exchange(&fs::File::open(&bin).unwrap(), &staged.temporary).unwrap();
        assert_eq!(versions(), (b"companion 3".to_vec(), updated.1.clone()));
        super::rollback_at(&root).unwrap();
        assert_eq!(installed(), b"companion 1");
        super::rollback_at(&root).unwrap();

        // A directory as the rename destination forces the second step to fail.
        assert!(staged.keep_displaced(&bin).is_err());
        assert!(!staged.temporary.exists());
        assert_eq!(versions(), updated);
        install(&third).unwrap();
        assert_eq!(versions(), (b"companion 3".to_vec(), Some(updated.0)));
        assert_eq!(fs::metadata(&previous).unwrap().ino(), old_inode);
        super::rollback_at(&root).unwrap();
        assert_eq!(installed(), b"companion 2");

        fs::set_permissions(&previous, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(install(&third).is_err());
        fs::remove_file(&previous).unwrap();
        symlink(&first, &previous).unwrap();
        assert!(install(&third).is_err());
        assert!(previous.is_symlink());
        fs::remove_file(&previous).unwrap();

        // Retry a first update interrupted just after its hard link was made.
        fs::hard_link(&binary, &previous).unwrap();
        assert!(super::rollback_at(&root).is_err());
        install(&third).unwrap();
        assert_eq!(kept(), Some(b"companion 2".to_vec()));
        assert_eq!(fs::read_dir(&bin).unwrap().count(), 3);
        let manifest = hosts.join("io.metldr.first_flow.json");
        assert!(manifest.is_file());
        fs::rename(&bin, base.join("aside")).unwrap();
        super::uninstall_at(&root, &browsers).unwrap();
        assert!(!receipt.exists() && !manifest.exists() && !bin.exists());
        fs::rename(base.join("aside"), &bin).unwrap();
        super::uninstall_at(&root, &browsers).unwrap();
        assert!(!manifest.exists() && !binary.exists() && kept().is_none());
        assert!(root.join("state").is_dir(), "saved history stays");
        fs::remove_dir_all(base).unwrap();
    }
}
