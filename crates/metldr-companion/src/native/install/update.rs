//! An installed extension can pin a release only after local, installation-wide consent.
use super::{BINARY, Replacement, backup_state, lock_root};
use crate::{Result, WIRE_VERSION, native::{config, installation::{decode_hex, update_origin}}};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, io::{self, Read, Write}, os::unix::fs::MetadataExt, path::{Path, PathBuf}, time::Duration};

const SETTING: &str = "metldr-updates.json";
const RUNNING: &str = "/proc/self/exe";
const MAX_BYTES: usize = 64 * 1024 * 1024;

fn target() -> Result<&'static str> {
    match (std::env::consts::ARCH, cfg!(target_env = "gnu")) {
        ("x86_64", true) => Ok("x86_64-unknown-linux-gnu"),
        ("aarch64", true) => Ok("aarch64-unknown-linux-gnu"),
        _ => Err("automatic updates are unavailable for this build".into()),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    version: String,
    target: String,
    wire: u8,
    bytes: usize,
    sha256: String,
}

const CALL: u64 = 9_007_199_254_740_991;
const RUN: &str = "companion-update";

// Older workers ignore unknown browser operations. Both versions can open the profile.
pub(in crate::native) fn query() -> serde_json::Value {
    serde_json::json!({"v": WIRE_VERSION, "kind": "browser_rpc", "call": CALL, "run": RUN,
        "operation": {"op": "companion_release"}})
}

pub(in crate::native) fn receive(pending: &mut Option<Consent>, request: &crate::model::Request) -> bool {
    let crate::model::Command::BrowserReply { call, run, result } = &request.command else {
        return false;
    };
    if *call != CALL || run != RUN || request.v != WIRE_VERSION || request.request != "browser-9007199254740991" {
        return false;
    }
    if let Some(consent) = pending.take()
        && let crate::browser_io::WireReply::Ok { value } = result
        && value.is_object()
        && let Ok(release) = Release::deserialize(value)
    {
        consent.start(release);
    }
    true
}

fn version(text: &str) -> Result<[u32; 3]> {
    let mut parts = text.split('.');
    let mut numbers = [0; 3];
    for number in &mut numbers {
        let part = parts.next().ok_or("missing version component")?;
        if !part.bytes().all(|b| b.is_ascii_digit()) || (part.len() > 1 && part.starts_with('0')) {
            return Err("invalid release version".into());
        }
        *number = part.parse()?;
    }
    if parts.next().is_some() {
        return Err("unexpected version component".into());
    }
    Ok(numbers)
}

fn built_version() -> Result<String> {
    #[derive(Deserialize)]
    struct Manifest { version: String }
    let manifest: Manifest = serde_json::from_str(include_str!("../../../../../public/manifest.json"))?;
    Ok(manifest.version)
}

pub(super) fn release_record() -> Result<()> {
    let record = Release::from_binary(fs::File::open(RUNNING)?)?;
    writeln!(io::stdout().lock(), "{}", serde_json::to_string(&record)?)?;
    Ok(())
}

fn asset(url: &reqwest::Url) -> bool {
    let Some(file) = url.path().strip_prefix("/github-production-release-asset/1078487529/") else { return false };
    let host = url.host_str() == Some("release-assets.githubusercontent.com");
    let anonymous = url.username().is_empty() && url.password().is_none();
    host && anonymous && url.scheme() == "https" && url.port().is_none() && url.fragment().is_none()
        && !file.is_empty() && file.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl Release {
    fn from_binary(binary: impl Read) -> Result<Self> {
        let mut digest = Sha256::new();
        let bytes = io::copy(&mut binary.take(MAX_BYTES as u64 + 1), &mut digest)?;
        let record = Self {
            version: built_version()?, target: target()?.into(), wire: WIRE_VERSION,
            bytes: bytes.try_into()?, sha256: format!("{:x}", digest.finalize()),
        };
        record.validate()?;
        Ok(record)
    }

    fn validate(&self) -> Result<[u32; 3]> {
        if !(1..=MAX_BYTES).contains(&self.bytes) {
            return Err("companion release must be between 1 byte and 64 MiB".into());
        }
        if self.target != target()? || self.wire != WIRE_VERSION || decode_hex(&self.sha256).is_none() {
            return Err("invalid companion release".into());
        }
        version(&self.version)
    }

    fn newer(&self) -> Result<bool> {
        Ok(self.validate()? > version(&built_version()?)?)
    }

    async fn download(&self) -> Result<Vec<u8>> {
        let url = format!("https://github.com/eliteresearchlab/metldr/releases/download/v{}/metldr-companion-{}", self.version, self.target);
        let client = reqwest::Client::builder()
            .https_only(true).no_proxy().referer(false)
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::custom(|next| {
                if next.previous().len() == 1 && asset(next.url()) { next.follow() } else { next.stop() }
            }))
            .build()?;
        let mut response = client.get(url).send().await?;
        if response.status() != reqwest::StatusCode::OK
            || response.content_length().is_some_and(|n| n != self.bytes as u64)
        {
            return Err("unexpected companion response".into());
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(self.bytes)?;
        while let Some(chunk) = response.chunk().await? {
            if chunk.len() > self.bytes - bytes.len() {
                return Err("companion exceeds advertised size".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    fn verify(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() != self.bytes || format!("{:x}", Sha256::digest(bytes)) != self.sha256 {
            return Err("companion release verification failed".into());
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
enum Status { Enabled, Incomplete, Failed, Installed }

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::native) struct Consent {
    origin: String,
    generation: u64,
    status: Status,
}

pub(super) fn clear(bin: &Path) -> Result<()> {
    match fs::remove_file(bin.join(SETTING)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => {
            result?;
            fs::File::open(bin)?.sync_all()?;
            Ok(())
        }
    }
}

fn read(bin: &Path) -> Result<Option<Consent>> {
    let path = bin.join(SETTING);
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        meta => check_private(&meta?)?,
    }
    let bytes = config::read_installed(&path)?;
    Ok(Some(serde_json::from_slice(&bytes).map_err(|_| "invalid companion update setting")?))
}

fn check_private(meta: &fs::Metadata) -> Result<()> {
    if !meta.is_file() || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1 || meta.mode() & 0o7777 != 0o600
    {
        return Err("expected an owned private companion file".into());
    }
    Ok(())
}

fn installed_root() -> Result<PathBuf> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let root = exe.parent().and_then(Path::parent).ok_or("missing installation root")?;
    if exe != root.join("bin").join(BINARY) {
        return Err("run the installed metldr-companion to manage updates".into());
    }
    Ok(root.to_owned())
}

// Check the running inode, not just its name: an older live process may outlast an update.
fn installed(root: &Path, running: &fs::File) -> Result<String> {
    let bin = root.join("bin");
    for dir in [root, bin.as_path()] {
        let meta = dir.symlink_metadata()?;
        if !meta.is_dir() || meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
            return Err("unsafe companion installation directory".into());
        }
    }
    let exe = bin.join(BINARY);
    let running = running.metadata()?;
    let current = exe.symlink_metadata()?;
    if (running.dev(), running.ino()) != (current.dev(), current.ino()) {
        return Err("the installed companion changed".into());
    }
    check_private(&bin.join("metldr-companion.json").symlink_metadata()?)?;
    update_origin(&exe, &root.join("state"))
}

pub(super) fn command(args: &[String]) -> Result<()> {
    let [action] = args else { return Err("usage: updates enable | disable | status".into()) };
    let root = installed_root()?;
    let _lock = lock_root(&root)?;
    let bin = root.join("bin");
    let origin = installed(&root, &fs::File::open(RUNNING)?)?;
    match action.as_str() {
        "enable" => {
            target()?;
            backup_state(&fs::File::open(&bin)?)?;
            Consent { origin, generation: getrandom::u64()?, status: Status::Enabled }.save(&bin)?;
            println!("automatic updates enabled");
        }
        "disable" => {
            clear(&bin)?;
            println!("automatic updates disabled");
        }
        "status" => match read(&bin)?.filter(|c| c.origin == origin).map(|c| c.status) {
            None => println!("automatic updates disabled"),
            Some(Status::Enabled) => println!("automatic updates enabled"),
            Some(Status::Incomplete) => println!("automatic updates enabled, update in progress or interrupted"),
            Some(Status::Failed) => println!("automatic updates enabled, last update failed"),
            Some(Status::Installed) => println!("automatic updates enabled, last update installed"),
        },
        _ => return Err("usage: updates enable | disable | status".into()),
    }
    Ok(())
}

pub(in crate::native) fn enabled(origin: &str) -> Option<Consent> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let consent = read(exe.parent()?).ok()??;
    if consent.origin != origin || target().is_err() { return None; }
    let root = exe.parent()?.parent()?;
    let running = fs::File::open(RUNNING).ok()?;
    (installed(root, &running).ok()? == origin).then_some(consent)
}

impl Consent {
    fn save(&self, bin: &Path) -> Result<()> {
        Replacement::stage(bin.join(SETTING), &serde_json::to_vec(self)?, 0o600, false)?.publish()?;
        fs::File::open(bin)?.sync_all()?;
        Ok(())
    }

    fn check(&self, root: &Path, running: &fs::File) -> Result<fs::File> {
        let lock = lock_root(root)?;
        if installed(root, running)? != self.origin || !read(&root.join("bin"))?.is_some_and(|c|
            c.origin == self.origin && c.generation == self.generation)
        {
            return Err("companion update consent changed".into());
        }
        Ok(lock)
    }

    fn start(self, release: Release) {
        if !matches!(release.newer(), Ok(true)) { return; }
        if std::thread::Builder::new().spawn(move || {
            if self.apply(release).is_err() {
                // Network errors may contain a signed redirect URL. Keep them out of logs.
                eprintln!("companion update failed or interrupted, see updates status");
            }
        }).is_err() {
            eprintln!("could not start the companion update");
        }
    }

    fn apply(mut self, release: Release) -> Result<()> {
        let root = installed_root()?;
        let bin = root.join("bin");
        // Serialize downloads across browser profiles without holding the installation lock.
        let running = fs::File::open(RUNNING)?;
        match running.try_lock() {
            Err(fs::TryLockError::WouldBlock) => return Ok(()),
            result => result?,
        }
        {
            let _lock = self.check(&root, &running)?;
            self.status = Status::Incomplete;
            self.save(&bin)?;
        }
        let bytes = (|| -> Result<Vec<u8>> {
            backup_state(&fs::File::open(&bin)?)?;
            tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(release.download())
        })();
        self.finish(&root, &running, &release, bytes)
    }

    fn finish(&mut self, root: &Path, running: &fs::File, release: &Release, bytes: Result<Vec<u8>>) -> Result<()> {
        let bin = root.join("bin");
        let verified = bytes.and_then(|bytes| {
            release.verify(&bytes)?;
            Ok(bytes)
        });
        let _lock = self.check(root, running)?;
        let result = verified.and_then(|bytes| Replacement::stage(bin.join(BINARY), &bytes, 0o755, true)?.publish());
        self.status = if result.is_ok() { Status::Installed } else { Status::Failed };
        self.save(&bin)?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_pinned_releases_and_one_asset_host() -> Result<()> {
        assert!(version("0.10.0")? > version("0.9.12")?);
        for bad in ["1.2", "1.02.3", "1.2.3/other", "1.2.3.4", "1.2.3-beta", "1.+2.3"] {
            assert!(version(bad).is_err());
        }
        let Ok(target) = target() else { return Ok(()) };
        let mut record = Release::from_binary(b"new".as_slice())?;
        assert_eq!(serde_json::to_value(&record)?, serde_json::json!({
            "version":built_version()?, "target":target, "wire":WIRE_VERSION,
            "bytes":3, "sha256":format!("{:x}", Sha256::digest(b"new")),
        }));
        assert!(!record.newer()?);
        record.version = "999.0.0".into();
        assert!(record.newer()?);
        record.verify(b"new")?;
        assert!(record.verify(b"old").is_err() && record.verify(b"ne").is_err());
        record.version = "0.0.0".into();
        assert!(!record.newer()?);
        record.bytes = MAX_BYTES + 1;
        assert!(record.newer().is_err());
        record.bytes = 3;
        record.wire = 0;
        assert!(record.newer().is_err());
        record.wire = WIRE_VERSION;
        record.target.push('/');
        assert!(record.newer().is_err());
        let url = "https://release-assets.githubusercontent.com/github-production-release-asset/1078487529/a-2";
        assert!(asset(&format!("{url}?sig=fixture").parse()?));
        for extra in ["/extra", "%2fextra", "#other"] {
            assert!(!asset(&format!("{url}{extra}").parse()?));
        }
        for bad in ["http://", "https://user@", "https://other.invalid/"] {
            assert!(!asset(&url.replace("https://", bad).parse()?));
        }
        Ok(())
    }

    #[test]
    fn consent_does_not_survive_revocation_or_a_different_installation() -> Result<()> {
        if target().is_err() { return Ok(()); }
        let base = std::env::temp_dir().join(format!("metldr-updates-{:016x}", getrandom::u64()?));
        fs::create_dir(&base)?;
        let root = base.canonicalize()?.join("root");
        let bin = root.join("bin");
        let build = base.join("build");
        let id = "a".repeat(32);
        fs::write(&build, b"first")?;
        super::super::install_at(&root, &[], &build, &id)?;
        let running = fs::File::open(bin.join(BINARY))?;
        assert!(read(&bin)?.is_none());
        let consent = Consent { origin: installed(&root, &running)?, generation: 1, status: Status::Incomplete };
        consent.save(&bin)?;
        drop(consent.check(&root, &running)?);
        clear(&bin)?;
        assert!(consent.check(&root, &running).is_err());
        let mut fresh = Consent { generation: 2, origin: consent.origin.clone(), status: Status::Enabled };
        fresh.save(&bin)?;
        assert!(consent.check(&root, &running).is_err());
        let mut pin = Release::from_binary(b"second".as_slice())?;
        pin.version = "999.0.0".into();
        assert!(pin.newer()?);
        assert!(fresh.finish(&root, &running, &pin, Ok(b"broken".to_vec())).is_err());
        assert_eq!(fs::read(bin.join(BINARY))?, b"first");
        fresh.finish(&root, &running, &pin, Ok(b"second".to_vec()))?;
        assert_eq!(fs::read(bin.join(BINARY))?, b"second");
        assert!(fresh.check(&root, &running).is_err());
        super::super::rollback_at(&root)?;
        assert_eq!(fs::read(bin.join(BINARY))?, b"first");
        assert!(read(&bin)?.is_none() && fresh.check(&root, &running).is_err());
        fresh.save(&bin)?;
        super::super::install_at(&root, &[], &build, &"b".repeat(32))?;
        assert!(read(&bin)?.is_none());
        fs::remove_dir_all(base)?;
        Ok(())
    }
}
