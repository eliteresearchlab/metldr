use crate::{CONFIG_MAX, Result};
use serde::Deserialize;
use std::{
    fs::File,
    io::Read,
    net::SocketAddr,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BridgeConfig {
    pub(super) socket: PathBuf,
    pub(super) capability: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BootstrapConfig {
    state: PathBuf,
    #[serde(default)]
    origin: Option<String>,
    extension_origin: String,
    #[serde(default)]
    pi_profile: Option<PathBuf>,
    #[serde(default)]
    codex_profile: Option<PathBuf>,
    #[serde(default)]
    opencode_profile: Option<PathBuf>,
    #[serde(default)]
    browser_route: Option<crate::https_profile::Config>,
    #[serde(default)]
    responses_route: Option<crate::https_profile::Config>,
    #[serde(default)]
    google_route: Option<crate::https_profile::Config>,
    #[serde(default)]
    chat_route: Option<crate::https_profile::Config>,
    #[serde(default)]
    bridge: Option<BridgeConfig>,
}

#[derive(Clone)]
pub(crate) struct Fixture {
    pub(crate) origin: String,
    pub(crate) address: SocketAddr,
}

pub(super) enum Mode {
    Stdio,
    SocketOwner,
    Bridge,
}

pub(super) struct Config {
    #[cfg(target_os = "linux")]
    pub(super) updates: Option<super::install::update::Consent>,
    pub(super) state: PathBuf,
    pub(super) fixture: Option<Fixture>,
    pub(super) extension_origin: String,
    pub(super) bridge: Option<BridgeConfig>,
    pub(super) mode: Mode,
    pi_profile: Option<PathBuf>,
    codex_profile: Option<PathBuf>,
    opencode_profile: Option<PathBuf>,
    pub(super) browser_route: Option<crate::https_profile::Config>,
    pub(super) responses_route: Option<crate::https_profile::Config>,
    pub(super) google_route: Option<crate::https_profile::Config>,
    pub(super) chat_route: Option<crate::https_profile::Config>,
}

pub(crate) fn parse_bootstrap_config(bytes: &[u8]) -> Result<BootstrapConfig> {
    if bytes.len() > CONFIG_MAX {
        return Err("bootstrap config exceeds bound".into());
    }
    Ok(serde_json::from_slice(bytes)?)
}

pub(crate) fn valid_parent_window_arg(args: &[String]) -> bool {
    match args {
        [] => true,
        [arg] => arg
            .strip_prefix("--parent-window=")
            .is_some_and(|value| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())),
        _ => false,
    }
}

pub(super) fn valid_extension_origin(origin: &str) -> bool {
    origin
        .strip_prefix("chrome-extension://")
        .and_then(|s| s.strip_suffix('/'))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b)))
}

pub(super) fn read_bounded(path: &Path) -> Result<Vec<u8>> {
    read_config(File::open(path)?, 0)
}

/// Installed configuration and browser registrations must be regular files.
/// Personal configuration and agent profiles may be links.
pub(super) fn read_installed(path: &Path) -> Result<Vec<u8>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_SHARE_READ: u32 = 1;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).share_mode(FILE_SHARE_READ);
    }
    #[cfg(not(any(unix, windows)))]
    return Err("installed configuration verification is unavailable".into());

    let file = options.open(path)?;
    let metadata = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("invalid installed companion configuration".into());
        }
    }
    if !metadata.is_file() || metadata.len() > CONFIG_MAX as u64 {
        return Err("invalid installed companion configuration".into());
    }
    // Reserve the extra byte used to detect growth beyond the limit.
    read_config(file, metadata.len() as usize + 1)
}

fn read_config(file: File, capacity: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(capacity);
    file.take((CONFIG_MAX + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > CONFIG_MAX {
        return Err("configuration exceeds bound".into());
    }
    Ok(bytes)
}

impl Config {
    pub(super) fn load(args: &[String]) -> Result<Self> {
        #[cfg(target_os = "linux")]
        let mut updates = None;
        let (bootstrap, mode) = match args {
            [flag, path] if flag == "--owner-config" => (
                parse_bootstrap_config(&read_bounded(Path::new(path))?)?,
                Mode::SocketOwner,
            ),
            [actual, tail @ ..] if actual.starts_with("chrome-extension://") => {
                if !valid_parent_window_arg(tail) {
                    return Err("unexpected Chrome native host arguments".into());
                }
                let config = match std::env::var_os("METLDR_FIRST_FLOW_CONFIG") {
                    Some(path) => parse_bootstrap_config(&read_bounded(Path::new(&path))?)?,
                    None => BootstrapConfig {
                        state: {
                            let state = super::installation::select_state(actual)?;
                            #[cfg(target_os = "linux")]
                            {
                                updates = super::install::update::enabled(actual);
                            }
                            state
                        },
                        extension_origin: actual.clone(),
                        origin: None,
                        pi_profile: None,
                        codex_profile: None,
                        opencode_profile: None,
                        bridge: None,
                        browser_route: None,
                        responses_route: None,
                        google_route: None,
                        chat_route: None,
                    },
                };
                if actual != &config.extension_origin {
                    return Err("extension origin not authorized".into());
                }
                let mode = if config.bridge.is_some() {
                    Mode::Bridge
                } else {
                    Mode::Stdio
                };
                (config, mode)
            }
            [
                state_flag,
                state,
                origin_flag,
                origin,
                extension_flag,
                expected,
                actual,
                tail @ ..,
            ] if state_flag == "--state"
                && origin_flag == "--origin"
                && extension_flag == "--extension-origin" =>
            {
                if expected != actual {
                    return Err("extension origin not authorized".into());
                }
                let pi_profile = match tail {
                    [flag, path, rest @ ..]
                        if flag == "--pi-profile" && valid_parent_window_arg(rest) =>
                    {
                        Some(PathBuf::from(path))
                    }
                    rest if valid_parent_window_arg(rest) => None,
                    _ => return Err("unexpected native host arguments".into()),
                };
                (
                    BootstrapConfig {
                        state: state.into(),
                        origin: Some(origin.clone()),
                        extension_origin: expected.clone(),
                        pi_profile,
                        codex_profile: None,
                        opencode_profile: None,
                        bridge: None,
                        browser_route: None,
                        responses_route: None,
                        google_route: None,
                        chat_route: None,
                    },
                    Mode::Stdio,
                )
            }
            _ => {
                return Err(
                    "expected owned state, loopback origin and extension origin arguments".into(),
                );
            }
        };
        let fixture = bootstrap
            .origin
            .as_deref()
            .map(|origin| -> Result<Fixture> {
                let url = reqwest::Url::parse(origin).map_err(|_| "invalid fixture origin")?;
                let address: SocketAddr = origin
                    .strip_prefix("http://")
                    .ok_or("fixture must use loopback HTTP")?
                    .parse()?;
                if !address.ip().is_loopback()
                    || !address.is_ipv4()
                    || address.port() == 0
                    || origin != format!("http://{address}")
                    || url.path() != "/"
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err("fixture must use IPv4 loopback".into());
                }
                Ok(Fixture {
                    origin: origin.to_owned(),
                    address,
                })
            })
            .transpose()?;
        if !valid_extension_origin(&bootstrap.extension_origin) {
            return Err("extension origin not authorized".into());
        }
        if let Some(bridge) = &bootstrap.bridge {
            bridge.validate(&bootstrap.state)?;
        }
        if matches!(mode, Mode::SocketOwner) && bootstrap.bridge.is_none() {
            return Err("owner requires bridge configuration".into());
        }
        Ok(Self {
            #[cfg(target_os = "linux")]
            updates,
            state: bootstrap.state,
            fixture,
            extension_origin: bootstrap.extension_origin,
            bridge: bootstrap.bridge,
            mode,
            pi_profile: bootstrap.pi_profile,
            codex_profile: bootstrap.codex_profile,
            opencode_profile: bootstrap.opencode_profile,
            browser_route: bootstrap.browser_route,
            google_route: bootstrap.google_route,
            chat_route: bootstrap.chat_route,
            responses_route: bootstrap.responses_route,
        })
    }

    /// The Pi profile file's executable, workspace, session folder, provider and model.
    fn pi_profile(&self) -> Result<Option<crate::harness_model::Profile>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct PiFile {
            executable: PathBuf,
            workspace: PathBuf,
            session_dir: PathBuf,
            provider: String,
            model: String,
            offline: bool,
        }
        let Some(path) = &self.pi_profile else {
            return Ok(None);
        };
        let file: PiFile = serde_json::from_slice(&read_bounded(path)?)?;
        let profile = crate::harness_model::Profile {
            executable: file.executable,
            workspace: file.workspace,
            session_dir: Some(file.session_dir),
            selection: Some(crate::harness_model::Selection {
                model: file.model,
                mode: None,
                provider: Some(file.provider),
            }),
            offline: file.offline,
        };
        profile.validate()?;
        let session_dir = profile.session_dir.as_ref().ok_or("Pi profile has no session folder")?;
        std::fs::create_dir_all(session_dir)?;
        let profile = crate::harness_model::Profile {
            executable: profile.executable.canonicalize()?,
            workspace: profile.workspace.canonicalize()?,
            session_dir: Some(session_dir.canonicalize()?),
            ..profile
        };
        if !profile.executable.is_file() || !profile.workspace.is_dir() {
            return Err("Pi profile executable or workspace is unavailable".into());
        }
        Ok(Some(profile))
    }

    pub(super) fn agent_profile(
        &self,
        kind: crate::agent_settings::Kind,
    ) -> Result<Option<crate::harness_model::Profile>> {
        use crate::agent_settings::Kind;
        let path = match kind {
            Kind::Pi => return self.pi_profile(),
            Kind::Codex => &self.codex_profile,
            Kind::Opencode => &self.opencode_profile,
            Kind::Claude => return Ok(None),
        };
        let Some(path) = path else {
            return Ok(None);
        };
        let mut profile: crate::harness_model::Profile =
            serde_json::from_slice(&read_bounded(path)?)?;
        profile.validate()?;
        profile.executable = profile.executable.canonicalize()?;
        profile.workspace = profile.workspace.canonicalize()?;
        if !profile.executable.is_file() || !profile.workspace.is_dir() {
            let label = kind.harness().label;
            return Err(format!("{label} profile executable or workspace is unavailable").into());
        }
        Ok(Some(profile))
    }
}

impl BridgeConfig {
    fn validate(&self, state: &Path) -> Result<()> {
        if !state.is_absolute()
            || !self.socket.is_absolute()
            || self.socket.as_os_str().len() > 100
            || self.socket.file_name().is_none()
            || self.capability.len() != 64
            || !self
                .capability
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("invalid bridge configuration".into());
        }
        let parent = self
            .socket
            .parent()
            .ok_or("bridge socket parent absent")?
            .canonicalize()?;
        if state
            .parent()
            .ok_or("state parent absent")?
            .canonicalize()?
            != parent
        {
            return Err("bridge socket is outside state parent".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if std::fs::metadata(parent)?.permissions().mode() & 0o077 != 0 {
                return Err("bridge parent is not private".into());
            }
        }
        Ok(())
    }
}
