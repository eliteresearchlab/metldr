use super::{Connection, KeyChange, Pending, Protocol, Selection, Slot};
use crate::{Result, flow::Owner, https_profile::Profile};
use metldr_native_credentials::CredentialId;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Runtime {
    pub job: Option<JoinHandle<()>>,
    pub started: Option<Instant>,
    pub states: BTreeMap<Protocol, &'static str>,
    pub notice: Option<&'static str>,
    /// The System One connection, also published to `crate::decisions` for the browser tools.
    pub decision_route: Option<Profile>,
}

pub(crate) enum Completion {
    Saved {
        pending: Pending,
        result: std::result::Result<Profile, &'static str>,
    },
    Loaded {
        request: Option<String>,
        profiles: Vec<(Protocol, std::result::Result<Profile, &'static str>)>,
    },
    Cleaned {
        removed: Vec<String>,
        failed: bool,
    },
}

impl Runtime {
    pub fn check_deadline(&self) -> Result<Option<Instant>> {
        if self.job.is_none() {
            return Ok(None);
        }
        let deadline = self
            .started
            .ok_or("provider settings job missing start time")?
            + Duration::from_secs(120);
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "provider settings worker timed out; restart to recover",
            )
            .into());
        }
        Ok(Some(deadline))
    }

    pub fn public(&self, settings: &super::Settings) -> Value {
        let connections: Vec<_> = Protocol::KEYED.into_iter().map(|protocol| {
            let slot = settings.slot(protocol);
            let (state, endpoint, model, keyless, timeout) = match &slot.selection {
                Selection::Unmanaged => ("unmanaged", None, None, false, None),
                Selection::Removed => ("removed", None, None, false, None),
                Selection::Configured { connection } => (
                    self.states.get(&protocol).copied().unwrap_or("loading"),
                    Some(connection.endpoint.as_str()), Some(connection.model.as_str()),
                    connection.keyless, connection.timeout_secs,
                ),
            };
            let mut row = json!({"protocol":protocol,"revision":slot.revision,"state":state,"endpoint":endpoint,"model":model});
            // Sent only when set, so a panel from before these fields still reads every default row.
            if keyless {
                row["keyless"] = true.into();
            }
            if let Some(timeout) = timeout {
                row["timeout_secs"] = timeout.into();
            }
            row
        }).collect();
        json!({"busy":self.job.is_some(),"pending":settings.pending.as_ref().map(|p|p.protocol),
            "cleanup_pending":!settings.retired.is_empty(),"notice":self.notice,"connections":connections})
    }
}

impl Owner {
    pub(crate) fn provider_route(&self, protocol: Protocol) -> Option<&Profile> {
        match protocol {
            Protocol::Messages => self.browser_route.as_ref(),
            Protocol::Responses => self.responses_route.as_ref(),
            Protocol::GoogleInteractions => self.google_route.as_ref(),
            Protocol::ChatCompletions => self.chat_route.as_ref(),
            Protocol::SystemOne => self.settings.decision_route.as_ref(),
            // Chrome's built-in model runs in the extension; the companion has no route to it.
            Protocol::ChromeAi => None,
        }
    }

    pub(crate) fn set_provider_route(&mut self, protocol: Protocol, profile: Option<Profile>) {
        if protocol == Protocol::SystemOne {
            crate::decisions::publish(profile.clone());
        }
        *match protocol {
            Protocol::Messages => &mut self.browser_route,
            Protocol::Responses => &mut self.responses_route,
            Protocol::GoogleInteractions => &mut self.google_route,
            Protocol::ChatCompletions => &mut self.chat_route,
            Protocol::SystemOne => &mut self.settings.decision_route,
            Protocol::ChromeAi => return,
        } = profile;
    }

    fn provider_admit(&mut self, request: &str, protocol: Protocol, revision: u64) -> Result<bool> {
        self.refresh_saved_settings()?;
        let slot = self.state.providers.slot(protocol);
        if slot.last_request.as_deref() == Some(request) {
            self.reply_view(Some(request), "view", true)?;
            return Ok(false);
        }
        if self.settings.job.is_some() || self.state.providers.pending.is_some() {
            return Err("provider settings are busy; refresh the view before retrying".into());
        }
        if slot.revision != revision {
            return Err("provider connection changed; refresh the view before saving".into());
        }
        if self.state.providers.retired.len() >= super::model::MAX_RETIRED {
            return Err("provider cleanup capacity reached; refresh to retry cleanup".into());
        }
        if self
            .state
            .providers
            .slots
            .values()
            .any(|slot| slot.last_request.as_deref() == Some(request))
        {
            return Err("provider request identity already used".into());
        }
        Ok(true)
    }

    pub(crate) fn provider_save(
        &mut self,
        request: &str,
        protocol: Protocol,
        expected: u64,
        endpoint: String,
        model: String,
        key: KeyChange,
        timeout_secs: Option<u16>,
    ) -> Result<()> {
        if !self.provider_admit(request, protocol, expected)? {
            return Ok(());
        }
        let slot = self.state.providers.slot(protocol);
        let previous = match &slot.selection {
            Selection::Configured { connection } => Some((
                connection.credential.clone(),
                connection.keyless,
                connection.timeout_secs,
            )),
            _ => None,
        };
        // No timeout field keeps the saved one; 0 returns to the client default.
        let timeout_secs = match timeout_secs {
            None => previous.as_ref().and_then(|(_, _, timeout)| *timeout),
            Some(0) => None,
            Some(secs) => Some(secs),
        };
        let keyless = match &key {
            KeyChange::None => true,
            KeyChange::Replace { .. } => false,
            KeyChange::Keep => {
                previous
                    .as_ref()
                    .ok_or("a new connection requires an API key")?
                    .1
            }
        };
        // Keep reads the saved key only when the previous connection had one.
        let previous =
            previous.and_then(|(credential, keyless, _)| (!keyless).then_some(credential));
        let revision = expected
            .checked_add(1)
            .ok_or("provider revision capacity reached")?;
        let mut next = self.state.providers.clone();
        let scope = match &next.scope {
            Some(scope) => scope.clone(),
            None => CredentialId::generate()?.as_str().to_owned(),
        };
        next.scope = Some(scope.clone());
        let trust_pem = match &slot.selection {
            Selection::Configured { connection } => connection.trust_pem.clone(),
            _ => self
                .provider_route(protocol)
                .and_then(Profile::trust_pem)
                .map(String::from_utf8)
                .transpose()
                .map_err(|_| "provider trust certificate must be UTF-8 PEM")?,
        };
        let connection = Connection {
            endpoint,
            model,
            credential: CredentialId::generate()?.as_str().to_owned(),
            trust_pem,
            keyless,
            timeout_secs,
        };
        connection.profile(protocol, &scope, revision)?;
        let pending = Pending {
            request: request.into(),
            protocol,
            revision,
            connection,
        };
        next.pending = Some(pending.clone());
        self.persist_settings(next, self.state.agent_settings.clone())?;
        self.settings.notice = None;
        self.settings.started = Some(Instant::now());
        self.settings.job = Some(super::worker::save(
            self.disk.lease(),
            self.tx.clone(),
            scope,
            pending,
            previous,
            key,
        ));
        self.publish()
    }

    pub(crate) fn provider_remove(
        &mut self,
        request: &str,
        protocol: Protocol,
        expected: u64,
    ) -> Result<()> {
        if !self.provider_admit(request, protocol, expected)? {
            return Ok(());
        }
        let slot = self.state.providers.slot(protocol);
        let mut next = self.state.providers.clone();
        if let Selection::Configured { connection } = slot.selection {
            connection.retire(&mut next.retired);
        }
        next.slots.insert(
            protocol,
            Slot {
                revision: expected
                    .checked_add(1)
                    .ok_or("provider revision capacity reached")?,
                selection: Selection::Removed,
                last_request: Some(request.into()),
            },
        );
        self.persist_settings(next, self.state.agent_settings.clone())?;
        self.set_provider_route(protocol, None);
        self.settings.notice = None;
        self.settings.states.remove(&protocol);
        self.provider_cleanup()?;
        self.publish()?;
        self.reply_view(Some(request), "view", true)
    }

    pub(crate) fn provider_load(&mut self, request: Option<String>) -> Result<()> {
        self.refresh_saved_settings()?;
        if self.settings.job.is_some() {
            return Err("provider settings are busy".into());
        }
        self.persist_settings(self.state.providers.clone(), self.state.agent_settings.clone())?;
        for protocol in Protocol::KEYED {
            if self.state.providers.managed(protocol) {
                self.set_provider_route(protocol, None);
                self.settings.states.insert(protocol, "loading");
            }
        }
        self.settings.notice = None;
        self.settings.started = Some(Instant::now());
        self.settings.job = Some(super::worker::load(
            self.disk.lease(),
            self.tx.clone(),
            self.state.providers.clone(),
            request,
        ));
        self.publish()
    }

    fn provider_cleanup(&mut self) -> Result<()> {
        if self.state.providers.retired.is_empty() {
            return Ok(());
        }
        if self.settings.job.is_some() || self.state.providers.pending.is_some() {
            return Err("provider cleanup cannot overlap a write".into());
        }
        let scope = self
            .state
            .providers
            .scope
            .clone()
            .ok_or("provider cleanup scope missing")?;
        self.settings.started = Some(Instant::now());
        self.settings.job = Some(super::worker::cleanup(
            self.disk.lease(),
            self.tx.clone(),
            scope,
            self.state.providers.retired.clone(),
        ));
        Ok(())
    }

    pub(crate) fn provider_completed(&mut self, completion: Completion) -> Result<()> {
        self.refresh_saved_settings()?;
        self.settings
            .job
            .take()
            .ok_or("provider completion without worker")?
            .join()
            .map_err(|_| "provider settings worker panicked")?;
        self.settings.started = None;
        match completion {
            Completion::Saved { pending, result } => {
                let current = self
                    .state
                    .providers
                    .pending
                    .as_ref()
                    .ok_or("provider transaction missing")?;
                if current.request != pending.request
                    || current.connection.credential != pending.connection.credential
                {
                    return Err("provider transaction completion mismatch".into());
                }
                let mut next = self.state.providers.clone();
                next.pending = None;
                let (profile, error) = match result {
                    Ok(profile) => {
                        if let Selection::Configured { connection } =
                            next.slot(pending.protocol).selection
                        {
                            connection.retire(&mut next.retired);
                        }
                        next.slots.insert(
                            pending.protocol,
                            Slot {
                                revision: pending.revision,
                                selection: Selection::Configured {
                                    connection: pending.connection,
                                },
                                last_request: Some(pending.request.clone()),
                            },
                        );
                        (Some(profile), None)
                    }
                    Err(error) => {
                        pending.connection.retire(&mut next.retired);
                        (None, Some(error))
                    }
                };
                self.persist_settings(next, self.state.agent_settings.clone())?;
                if let Some(profile) = profile {
                    self.set_provider_route(pending.protocol, Some(profile));
                    self.settings.states.insert(pending.protocol, "ready");
                }
                self.settings.notice = error;
                self.provider_cleanup()?;
                self.publish()?;
                if let Some(error) = error {
                    self.emit(json!({"v":crate::WIRE_VERSION,"request":pending.request,"kind":"error","message":error}))
                } else {
                    self.reply_view(Some(&pending.request), "view", true)
                }
            }
            Completion::Loaded { request, profiles } => {
                self.persist_settings(self.state.providers.clone(), self.state.agent_settings.clone())?;
                for (protocol, result) in profiles {
                    match result {
                        Ok(profile) => {
                            self.set_provider_route(protocol, Some(profile));
                            self.settings.states.insert(protocol, "ready");
                        }
                        Err(state) => {
                            self.set_provider_route(protocol, None);
                            self.settings.states.insert(protocol, state);
                        }
                    }
                }
                self.provider_cleanup()?;
                self.publish()?;
                if let Some(request) = request {
                    self.reply_view(Some(&request), "view", true)?;
                }
                Ok(())
            }
            Completion::Cleaned { removed, failed } => {
                let mut next = self.state.providers.clone();
                next.retired.retain(|id| !removed.contains(id));
                self.persist_settings(next, self.state.agent_settings.clone())?;
                if failed {
                    self.settings.notice = Some("Credential cleanup is pending. Refresh to retry.");
                }
                self.publish()
            }
        }
    }
}
