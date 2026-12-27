//! Desktop apps that can use metldr's browser tools (B1.11): the entry in an app's own settings
//! and the private receipt that takes it out again.

mod config;
mod file;

use crate::{Result, browser_mcp};
use config::Format;
use file::Settings;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The apps whose settings metldr can change.
const APPS: [&str; 4] = ["claude_desktop", "codex_app", "opencode_desktop", "cursor"];

/// What metldr remembers of one connection, in a private file of its own.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    /// The app's settings file as detection found it.
    config: PathBuf,
    /// SHA-256 of that file after the entry went in; the same bytes come out exactly.
    written: String,
    /// Whether metldr made the file.
    created: bool,
    /// The browser profile that lends to this app; it names the socket.
    profile: String,
    /// What the app's bridge shows to be let in; empty once access is taken away.
    key: String,
    /// Whether the reader answered the app's first use with Allow.
    allowed: bool,
}

impl Receipt {
    fn path(root: &Path, app: &str) -> PathBuf {
        root.join(format!("{app}.json"))
    }

    fn backup(root: &Path, app: &str) -> PathBuf {
        root.join(format!("{app}.backup"))
    }

    fn load(root: &Path, app: &str) -> Result<Option<Self>> {
        match fs::read(Self::path(root, app)) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn save(&self, root: &Path, app: &str) -> Result<()> {
        file::publish(&Self::path(root, app), &serde_json::to_vec(self)?, 0o600, || Ok(()))
    }
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn label(app: &str) -> &'static str {
    metldr_harness::detect::app_label(app).unwrap_or("Desktop app")
}

/// Puts metldr into the app's settings at `config` and records how to take it out again.
fn connect(root: &Path, profile: &str, app: &str, config: &Path, command: &str) -> Result<()> {
    let format = Format::of(app).ok_or("This app has no settings file metldr can change.")?;
    let mut key = [0; 32];
    getrandom::fill(&mut key)?;
    let key = browser_mcp::hex(&key);
    if let Some(old) = Receipt::load(root, app)? {
        let settings = Settings::open(&old.config)?;
        if !old.key.is_empty() && settings.text()?.is_some_and(|text| format.holds(text, app)) {
            // The entry is in place; a connection made in another browser profile moves here.
            if old.profile != profile {
                Receipt { profile: profile.into(), key, allowed: false, ..old }.save(root, app)?;
            }
            return Ok(());
        }
        disconnect(root, app)?;
    }
    let settings = Settings::open(config)?;
    let before = settings.text()?;
    let after = format.add(before.unwrap_or(format.empty()), command, app)?;
    let receipt = Receipt {
        config: config.into(),
        written: sha256(after.as_bytes()),
        created: before.is_none(),
        profile: profile.into(),
        key,
        allowed: false,
    };
    if let Some(before) = &settings.bytes {
        file::publish(&Receipt::backup(root, app), before, 0o600, || Ok(()))?;
    }
    receipt.save(root, app)?;
    settings.write(after.as_bytes()).inspect_err(|_| forget(root, app))
}

/// Takes access away, then takes metldr out of the app's settings: the first bytes come back when
/// nothing else changed the file, and only the entry goes when something did.
fn disconnect(root: &Path, app: &str) -> Result<()> {
    let Some(mut receipt) = Receipt::load(root, app)? else {
        return Ok(());
    };
    receipt.key.clear();
    receipt.save(root, app)?;
    if !receipt.config.parent().is_some_and(Path::is_dir) {
        // The app and its settings are gone.
        forget(root, app);
        return Ok(());
    }
    let settings = Settings::open(&receipt.config)?;
    if let Some(bytes) = &settings.bytes {
        let untouched = sha256(bytes) == receipt.written;
        let first = fs::read(Receipt::backup(root, app)).ok().filter(|_| untouched);
        if untouched && receipt.created {
            settings.delete()?;
        } else if let Some(first) = first {
            settings.write(&first)?;
        } else {
            let format = Format::of(app).ok_or("unknown app")?;
            if let Some(text) = format.remove(settings.text()?.unwrap_or_default(), app)? {
                settings.write(text.as_bytes())?;
            }
        }
    }
    forget(root, app);
    Ok(())
}

fn forget(root: &Path, app: &str) {
    let _ = fs::remove_file(Receipt::path(root, app));
    let _ = fs::remove_file(Receipt::backup(root, app));
}

/// Takes metldr out of every app, for `uninstall`; the names of the ones it left.
pub(super) fn disconnect_all(root: &Path) -> Vec<(&'static str, Result<()>)> {
    let connected = |app: &str| Receipt::path(root, app).exists();
    APPS
        .into_iter()
        .filter(|app| connected(app))
        .map(|app| (label(app), disconnect(root, app)))
        .collect()
}

#[cfg(all(test, unix))]
mod checks {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("metldr-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        crate::native::private_folder(&folder.join("apps")).unwrap();
        folder.canonicalize().unwrap()
    }

    #[test]
    fn disconnect_puts_the_settings_back_exactly() {
        let home = folder("connect");
        let (root, config) = (home.join("apps"), home.join("mcp.json"));
        let first = b"{\n  // mine\n  \"mcpServers\": {},\n}";
        fs::write(&config, first).unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o640)).unwrap();
        let load = || Receipt::load(&root, "cursor").unwrap();

        connect(&root, "one", "cursor", &config, "/bin/metldr").unwrap();
        let receipt = load().unwrap();
        let written = fs::read_to_string(&config).unwrap();
        assert!(written.contains("// mine") && !written.contains(&receipt.key), "the key stays private");
        assert!(!receipt.allowed && receipt.key.len() == 64);
        for private in ["cursor.json", "cursor.backup"] {
            assert_eq!(fs::metadata(root.join(private)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Another profile takes the connection over with a new key.
        connect(&root, "two", "cursor", &config, "/bin/metldr").unwrap();
        assert!(load().is_some_and(|moved| moved.profile == "two" && moved.key != receipt.key));

        disconnect(&root, "cursor").unwrap();
        assert_eq!(fs::read(&config).unwrap(), first);
        assert_eq!(fs::metadata(&config).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0, "nothing is left behind");

        // A file metldr made goes away again; one that changed since only loses the entry.
        fs::remove_file(&config).unwrap();
        connect(&root, "one", "cursor", &config, "/bin/metldr").unwrap();
        disconnect(&root, "cursor").unwrap();
        assert!(!config.exists());
        fs::write(&config, first).unwrap();
        connect(&root, "one", "cursor", &config, "/bin/metldr").unwrap();
        let changed = fs::read_to_string(&config).unwrap().replace("// mine", "// changed");
        fs::write(&config, changed).unwrap();
        disconnect(&root, "cursor").unwrap();
        assert_eq!(fs::read_to_string(&config).unwrap(), "{\n  // changed\n  \"mcpServers\": {\n  },\n}");
        // A file that no longer reads is left alone, and access is gone all the same.
        connect(&root, "one", "cursor", &config, "/bin/metldr").unwrap();
        fs::write(&config, "{ broken").unwrap();
        assert!(disconnect(&root, "cursor").is_err());
        assert!(load().is_some_and(|receipt| receipt.key.is_empty()));
        assert_eq!(fs::read_to_string(&config).unwrap(), "{ broken");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn links_lead_only_to_the_readers_own_file_and_late_changes_win() {
        let home = folder("links");
        let (root, link, real) = (home.join("apps"), home.join("mcp.json"), home.join("dotfiles.json"));
        fs::write(&real, "{}").unwrap();
        symlink(&real, &link).unwrap();
        connect(&root, "one", "cursor", &link, "/bin/metldr").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink(), "the link stays");
        disconnect(&root, "cursor").unwrap();
        assert_eq!(fs::read(&real).unwrap(), b"{}");

        let settings = Settings::open(&link).unwrap();
        fs::write(&real, "{\"theirs\":1}").unwrap();
        assert!(settings.write(b"{}").is_err(), "a change in between is kept");
        assert_eq!(fs::read(&real).unwrap(), b"{\"theirs\":1}");
        assert_eq!(fs::read_dir(&home).unwrap().count(), 3, "no half written file is left");

        for target in ["/etc/hostname", "/dev/null", "/nowhere/at/all"] {
            fs::remove_file(&link).unwrap();
            symlink(target, &link).unwrap();
            assert!(connect(&root, "one", "cursor", &link, "/bin/metldr").is_err(), "{target}");
        }
        assert!(Receipt::load(&root, "cursor").unwrap().is_none());
        fs::remove_dir_all(home).unwrap();
    }
}
