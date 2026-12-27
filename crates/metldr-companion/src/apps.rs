//! Desktop apps that use metldr's browser tools on a tab the reader lends them (B1.11).
//!
//! What is on disk, an entry in the app's settings and a private key, only lets an app ask. A
//! loan of one tab is made by a press in the panel and lives in memory until it ends.

#[cfg(unix)]
mod bridge;
mod config;
mod file;
#[cfg(unix)]
mod listener;
mod loan;

#[cfg(unix)]
pub(super) use bridge::run as bridge;

use crate::{Result, browser_mcp};
use config::Format;
use file::Settings;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};

/// The apps whose settings metldr can change.
const APPS: [&str; 4] = ["claude_desktop", "codex_app", "opencode_desktop", "cursor"];
/// How long `Not now` keeps an app from asking again.
const QUIET: Duration = Duration::from_secs(60);

/// An editor may empty a settings file, or take it away, for a moment while it saves. One found
/// like that has lost its entry only when a look this much later still finds it so.
const SAVING: Duration = Duration::from_secs(3);

/// One tool call from an app's bridge.
pub(crate) struct Call {
    app: String,
    key: String,
    pub(crate) message: Value,
    pub(crate) updates: mpsc::Sender<String>,
    pub(crate) reply: oneshot::Sender<String>,
    /// Held while the call runs on a lent tab, so an idle loan can be told from a busy one.
    pub(crate) busy: Option<Arc<()>>,
}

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

struct Loan {
    app: String,
    run: String,
    calls: mpsc::Sender<Call>,
    busy: Arc<()>,
}

/// What an app's settings say about metldr's entry.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Entry {
    Present,
    /// The file has content, and the entry is not in it.
    Removed,
    /// The file is missing or empty.
    Blank,
    /// The file cannot be read now.
    Unknown,
}

#[derive(Default)]
pub(crate) struct Runtime {
    /// The private folder of an installed companion; absent, no app can be connected.
    root: Option<PathBuf>,
    profile: String,
    #[cfg(unix)]
    listener: Option<listener::Listener>,
    /// Apps that ask the reader; a time means `Not now` holds until then.
    asks: BTreeMap<String, Option<Instant>>,
    loan: Option<Loan>,
    /// Since when the settings of an app are found missing or empty.
    blank: RefCell<BTreeMap<String, Instant>>,
    /// Why the last change to an app's settings was refused.
    notice: Option<(String, String)>,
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

    fn socket(&self, root: &Path) -> PathBuf {
        root.join(format!("{}.sock", self.profile))
    }

    fn entry(&self, app: &str) -> Entry {
        if !self.config.parent().is_some_and(Path::is_dir) {
            return Entry::Blank;
        }
        let Ok(settings) = Settings::open(&self.config) else {
            return Entry::Unknown;
        };
        match settings.text() {
            Ok(text) if text.is_none_or(|text| text.trim().is_empty()) => Entry::Blank,
            Ok(Some(text)) => match Format::of(app).and_then(|format| format.holds(text, app)) {
                Some(true) => Entry::Present,
                Some(false) => Entry::Removed,
                None => Entry::Unknown,
            },
            _ => Entry::Unknown,
        }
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
        if !old.key.is_empty() && old.entry(app) == Entry::Present {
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

impl Runtime {
    /// The connections of the browser profile whose saved chats are at `state`.
    pub(super) fn open(state: &Path) -> Self {
        let root = crate::native::apps_root().filter(|root| root.parent() == state.parent());
        let profile = sha256(state.as_os_str().as_encoded_bytes())[..16].to_owned();
        Self { root, profile, ..Self::default() }
    }

    /// Whether the entry of `app` is out of its settings for good.
    fn gone(&self, receipt: &Receipt, app: &str) -> bool {
        let entry = receipt.entry(app);
        let mut blank = self.blank.borrow_mut();
        if entry != Entry::Blank {
            blank.remove(app);
            return entry == Entry::Removed;
        }
        blank.entry(app.to_owned()).or_insert_with(Instant::now).elapsed() >= SAVING
    }

    /// What is remembered of the connection of `app`. An entry taken out by hand takes access away.
    fn receipt(&self, app: &str) -> Option<Receipt> {
        let root = self.root.as_ref()?;
        let mut receipt = Receipt::load(root, app).ok()??;
        // Only the profile that made it: another one may see a connection while it is being made.
        if receipt.profile == self.profile && !receipt.key.is_empty() && self.gone(&receipt, app) {
            receipt.key.clear();
            receipt.allowed = false;
            let _ = receipt.save(root, app);
        }
        Some(receipt)
    }

    /// Where the row for `app` stands; `None` when it cannot be connected here.
    pub(super) fn state(&self, app: &metldr_harness::detect::AppInfo) -> Option<&'static str> {
        self.root.as_ref()?;
        Format::of(app.key)?;
        let receipt = self.receipt(app.key).filter(|receipt| !self.gone(receipt, app.key));
        let Some(receipt) = receipt else {
            return app.path.is_some().then_some("off");
        };
        Some(match &receipt {
            receipt if receipt.key.is_empty() => "revoked",
            receipt if receipt.profile != self.profile => "elsewhere",
            receipt if receipt.allowed => "allowed",
            _ => "connected",
        })
    }

    /// The run that held the lent tab ended.
    pub(super) fn settled(&mut self, run: &str) {
        self.loan.take_if(|loan| loan.run == run);
    }

    /// Adds what changes from moment to moment to the detected rows.
    pub(super) fn describe(&self, rows: &mut Value) {
        for row in rows.as_array_mut().into_iter().flatten() {
            let Some(app) = row["app"].as_str().map(str::to_owned) else {
                continue;
            };
            row["asking"] = json!(self.asks.get(&app).is_some_and(Option::is_none));
            if let Some((_, notice)) = self.notice.as_ref().filter(|(of, _)| *of == app) {
                row["notice"] = json!(notice);
            }
        }
    }

    /// Listens while an app is connected to this profile, and not otherwise.
    pub(super) fn listen(&mut self, tx: &std::sync::mpsc::SyncSender<crate::flow::Event>) -> Result<()> {
        #[cfg(unix)]
        {
            let Some(root) = &self.root else {
                return Ok(());
            };
            let mine = APPS.into_iter().any(|app| {
                self.receipt(app).is_some_and(|receipt| receipt.profile == self.profile && !receipt.key.is_empty())
            });
            if !mine {
                self.listener = None;
            } else if self.listener.is_none() {
                let path = root.join(format!("{}.sock", self.profile));
                self.listener = Some(listener::Listener::open(path, tx.clone())?);
            }
        }
        #[cfg(not(unix))]
        let _ = tx;
        Ok(())
    }

    /// Whether a tab is still lent to an app that lost its access.
    fn stray_loan(&self) -> bool {
        self.loan.as_ref().is_some_and(|loan| {
            self.receipt(&loan.app)
                .is_none_or(|receipt| receipt.key.is_empty() || receipt.profile != self.profile)
        })
    }

    /// The connection a caller proved with its key.
    fn admitted(&self, app: &str, key: &str) -> Option<Receipt> {
        Format::of(app)?;
        let receipt = self.receipt(app)?;
        (receipt.profile == self.profile
            && receipt.key.len() == 64
            && browser_mcp::constant_time_eq(key.as_bytes(), receipt.key.as_bytes()))
        .then_some(receipt)
    }

    /// Whether this asks the reader anew.
    fn ask(&mut self, app: &str) -> bool {
        let quiet = match self.asks.get(app) {
            Some(None) => true,
            Some(Some(until)) => Instant::now() < *until,
            None => false,
        };
        if !quiet {
            self.asks.insert(app.to_owned(), None);
        }
        !quiet
    }
}

impl crate::flow::Owner {
    /// Answers a call that may not reach the browser, or hands it to the tab lent to its app.
    pub(super) fn app_call(&mut self, call: Call) -> Result<()> {
        let apps = &mut self.agent_runtime.apps;
        let id = call.message["id"].clone();
        let refuse = |call: Call, reason: String| {
            let _ = call.reply.send(browser_mcp::tool_error(id, reason));
        };
        let Some(receipt) = apps.admitted(&call.app, &call.key) else {
            refuse(call, "This app is not connected to metldr. Connect it under Desktop apps in metldr's settings.".into());
            return self.end_stray_loan("app");
        };
        let app = call.app.clone();
        let name = label(&app);
        if receipt.entry(&app) == Entry::Blank {
            refuse(call, format!("{name}'s settings could not be read just now. Call this tool again."));
            return Ok(());
        }
        if let Some(loan) = apps.loan.as_ref().filter(|loan| loan.app == app && receipt.allowed) {
            let call = Call { busy: Some(loan.busy.clone()), ..call };
            if let Err(mpsc::error::TrySendError::Full(call)) = loan.calls.try_send(call) {
                refuse(call, "Too many browser steps are waiting. Call this tool again after one ends.".into());
            }
            return Ok(());
        }
        if !self.operations.is_empty() {
            // An agent metldr itself runs may read the same settings; it has browser tools of its own.
            refuse(call, "metldr is working on another task in this browser. If you run inside that task, use its own browser tools. Otherwise call this tool again when the task ends.".into());
            return Ok(());
        }
        refuse(call, if receipt.allowed {
            format!("No tab is lent to {name}. Ask the user to open the page, then the metldr side panel, and choose Lend this tab. Then call this tool again.")
        } else {
            format!("The user has not allowed {name} to use metldr yet. Ask them to open the metldr side panel and choose Allow, then call this tool again.")
        });
        if apps.ask(&app) {
            self.show_apps()?;
        }
        Ok(())
    }

    /// Shows a change that is not part of any chat.
    fn show_apps(&mut self) -> Result<()> {
        let current = crate::settings_records::viewed_run(&self.state);
        self.record_change(|edit, scope| Ok(((), Some(edit.refresh_view(scope, current.as_deref())?))))
    }

    /// Carries out `change` for one app; a refusal is a sentence in its row, not an error.
    fn change_app(&mut self, id: &str, app: &str, change: impl FnOnce(&mut Runtime, &Path) -> Result<()>) -> Result<()> {
        self.end_stray_loan(id)?;
        let apps = &mut self.agent_runtime.apps;
        let root = apps.root.clone().filter(|_| Format::of(app).is_some());
        let root = root.ok_or("this app cannot be connected")?;
        apps.notice = None;
        let changed = change(apps, &root).and_then(|()| apps.listen(&self.tx));
        if let Err(error) = changed {
            let reason = match error.downcast_ref::<std::io::Error>() {
                Some(error) => format!("Its settings file could not be changed: {error}."),
                None => error.to_string(),
            };
            apps.notice = Some((app.to_owned(), reason));
        }
        self.agent_runtime.detect_again();
        self.show_apps()?;
        self.reply_view(Some(id), "view", true)
    }

    pub(super) fn app_connect(&mut self, id: &str, app: &str) -> Result<()> {
        let config = crate::agent_settings::desktop_apps().into_iter().find(|found| found.key == app);
        let command = std::env::current_exe()?.canonicalize()?;
        let tx = self.tx.clone();
        self.change_app(id, app, |apps, root| {
            let config = config.and_then(|found| found.path).ok_or("This app was not found.")?;
            let command = command.to_str().ok_or("The companion's folder has a name metldr cannot write.")?;
            crate::native::private_folder(root)?;
            apps.asks.remove(app);
            connect(root, &apps.profile, app, &config, command)?;
            apps.listen(&tx).or_else(|error| disconnect(root, app).and(Err(error)))
        })
    }

    pub(super) fn app_disconnect(&mut self, id: &str, app: &str) -> Result<()> {
        self.agent_runtime.apps.asks.remove(app);
        if self.agent_runtime.apps.loan.as_ref().is_some_and(|loan| loan.app == app) {
            self.end_loan(id)?;
        }
        self.change_app(id, app, |_, root| disconnect(root, app))
    }

    /// The last side panel closed: nobody is there to watch the lent tab or to press Stop.
    pub(super) fn app_return(&mut self, id: &str) -> Result<()> {
        self.end_loan(id)?;
        self.reply_view(Some(id), "view", true)
    }

    fn end_stray_loan(&mut self, id: &str) -> Result<()> {
        if self.agent_runtime.apps.stray_loan() { self.end_loan(id) } else { Ok(()) }
    }

    fn end_loan(&mut self, id: &str) -> Result<()> {
        if let Some(run) = self.agent_runtime.apps.loan.as_ref().map(|loan| loan.run.clone()) {
            let prefix: String = id.chars().take(40).collect();
            if let Err(error) = self.stop_run(&format!("{prefix}-loan"), &run) {
                if crate::flow::fatal(error.as_ref()) {
                    return Err(error);
                }
                if let Some(operation) = self.operations.get(&run) {
                    operation.stop.store(true, std::sync::atomic::Ordering::Release);
                }
            }
        }
        Ok(())
    }

    pub(super) fn app_allow(&mut self, id: &str, app: &str) -> Result<()> {
        self.change_app(id, app, |apps, root| {
            let mut receipt = apps.receipt(app).ok_or("This app is not connected.")?;
            if receipt.profile != apps.profile || receipt.key.is_empty() {
                return Err("This app is not connected.".into());
            }
            receipt.allowed = true;
            receipt.save(root, app)
        })
    }

    /// `Not now`: the app stays connected and may ask again after a while.
    pub(super) fn app_dismiss(&mut self, id: &str, app: &str) -> Result<()> {
        self.change_app(id, app, |apps, _| {
            if let Some(ask) = apps.asks.get_mut(app) {
                *ask = Some(Instant::now() + QUIET);
            }
            Ok(())
        })
    }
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
        let apps = |profile: &str| Runtime { root: Some(root.clone()), profile: profile.into(), ..Runtime::default() };
        let key = load().unwrap().key;
        assert!(apps("two").admitted("cursor", &key).is_some());
        assert!(apps("two").admitted("cursor", &receipt.key).is_none(), "the old key is dead");
        assert!(apps("one").admitted("cursor", &key).is_none(), "another profile lends nothing");
        assert!(apps("two").admitted("../cursor", &key).is_none());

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
        // Settings that are missing or empty while an editor saves them keep the access; those that
        // stay so lose it.
        connect(&root, "one", "cursor", &config, "/bin/metldr").unwrap();
        let (mine, key, written) = (apps("one"), load().unwrap().key, fs::read(&config).unwrap());
        for empty in [true, false] {
            if empty { fs::write(&config, " \n").unwrap() } else { fs::remove_file(&config).unwrap() }
            assert!(mine.admitted("cursor", &key).is_some_and(|receipt| receipt.entry("cursor") == Entry::Blank));
            fs::write(&config, &written).unwrap();
            assert!(mine.admitted("cursor", &key).is_some_and(|receipt| receipt.entry("cursor") == Entry::Present));
        }
        fs::remove_file(&config).unwrap();
        assert!(mine.admitted("cursor", &key).is_some());
        *mine.blank.borrow_mut().get_mut("cursor").unwrap() -= SAVING;
        assert!(mine.admitted("cursor", &key).is_none() && load().unwrap().key.is_empty());
        fs::write(&config, first).unwrap();
        disconnect(&root, "cursor").unwrap();
        // An entry taken out by hand takes access away at once, and a new connection starts afresh.
        connect(&root, "one", "cursor", &config, "/bin/metldr").unwrap();
        let old = load().unwrap().key;
        Receipt { allowed: true, ..load().unwrap() }.save(&root, "cursor").unwrap();
        assert!(apps("one").admitted("cursor", &old).is_some());
        fs::write(&config, first).unwrap();
        assert!(apps("two").admitted("cursor", &old).is_none() && !load().unwrap().key.is_empty());
        assert!(apps("one").admitted("cursor", &old).is_none());
        assert!(load().is_some_and(|receipt| receipt.key.is_empty() && !receipt.allowed));
        connect(&root, "one", "cursor", &config, "/bin/metldr").unwrap();
        assert!(load().is_some_and(|receipt| receipt.key.len() == 64 && !receipt.allowed));
        // Settings whose folder is gone do not keep the app from being connected again.
        let gone = load().unwrap();
        Receipt { config: home.join("gone/mcp.json"), ..gone }.save(&root, "cursor").unwrap();
        fs::write(&config, first).unwrap();
        connect(&root, "one", "cursor", &config, "/bin/metldr").unwrap();
        assert_eq!(load().unwrap().entry("cursor"), Entry::Present);
        disconnect(&root, "cursor").unwrap();
        assert_eq!(fs::read(&config).unwrap(), first);
        // A folder that cannot be synced has the new file all the same.
        let folder = config.parent().unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o300)).unwrap();
        file::publish(&config, first, 0o600, || Ok(())).unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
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
