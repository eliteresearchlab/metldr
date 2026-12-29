use js_sys::Object;
use serde_json::json;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::{JsFuture, spawn_local};

use super::{BACKGROUND, profile, stop_report};
use crate::{MAX_FRAME, browser_background, call, flow, get};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Connecting,
    SelectingProfile,
    AwaitingReady,
    Ready,
}

#[derive(Default)]
pub(super) struct Gate {
    phase: Option<Phase>,
    pending: Vec<JsValue>,
}

impl Gate {
    pub(super) fn connect(&mut self) {
        self.phase = Some(Phase::Connecting);
        self.pending.clear();
    }

    pub(super) fn disconnect(&mut self) {
        self.phase = None;
        self.pending.clear();
    }

    pub(super) fn queue(&mut self, frame: JsValue) -> Result<bool, ()> {
        if self.phase == Some(Phase::Ready) {
            return Ok(true);
        }
        if self.phase.is_none() || self.pending.len() >= 16 {
            return Err(());
        }
        let raw = js_sys::JSON::stringify(&frame)
            .map_err(|_| ())?
            .as_string()
            .ok_or(())?;
        if raw.len() > MAX_FRAME {
            return Err(());
        }
        self.pending.push(frame);
        Ok(false)
    }

    pub(super) fn select_profile(&mut self) -> bool {
        if self.phase != Some(Phase::Connecting) {
            return false;
        }
        self.phase = Some(Phase::SelectingProfile);
        true
    }

    pub(super) fn awaiting_ready(&mut self) -> bool {
        if self.phase != Some(Phase::SelectingProfile) {
            return false;
        }
        self.phase = Some(Phase::AwaitingReady);
        true
    }

    pub(super) fn ready(&mut self) -> Option<Vec<JsValue>> {
        if !matches!(self.phase, Some(Phase::Connecting | Phase::AwaitingReady)) {
            return None;
        }
        self.phase = Some(Phase::Ready);
        Some(std::mem::take(&mut self.pending))
    }

    pub(super) fn is_ready(&self) -> bool {
        self.phase == Some(Phase::Ready)
    }

    pub(super) fn discard_request(&mut self, request: &str) {
        self.pending.retain(|frame| {
            get(frame, "request")
                .ok()
                .and_then(|value| value.as_string())
                .as_deref()
                != Some(request)
        });
    }

    pub(super) fn can_discard_changed(&self) -> bool {
        matches!(self.phase, Some(Phase::Connecting | Phase::AwaitingReady))
    }
}

pub(super) fn native_message(message: JsValue) {
    let raw = js_sys::JSON::stringify(&message)
        .ok()
        .and_then(|value| value.as_string());
    let Some(raw) = raw.filter(|raw| raw.len() <= MAX_FRAME) else {
        disconnect_current();
        return;
    };
    let kind = get(&message, "kind")
        .ok()
        .and_then(|value| value.as_string())
        .unwrap_or_default();
    if matches!(kind.as_str(), "profile_required" | "ready") {
        let Ok(frame) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return disconnect_current();
        };
        let Some(version) = frame["v"].as_u64().and_then(|v| u8::try_from(v).ok()) else {
            return disconnect_current();
        };
        if version != crate::WIRE_VERSION {
            return reject(version);
        }
        if kind == "profile_required" {
            let updates = frame["updates"] == true;
            if frame.as_object().is_none_or(|fields| fields.len() != 2 + usize::from(updates)) {
                return disconnect_current();
            }
            let native = BACKGROUND.with(|b| {
                let mut background = b.borrow_mut();
                if !background.readiness.select_profile() {
                    return None;
                }
                background.native.clone()
            });
            if let Some(native) = native {
                request_profile(native, updates);
            } else {
                disconnect_current();
            }
            return;
        }
    }
    if kind == "ready" {
        if !flow::is_snapshot_frame(message.clone(), "ready") {
            disconnect_current();
            return;
        }
        let (native, pending) = BACKGROUND.with(|b| {
            let mut background = b.borrow_mut();
            let pending = background.readiness.ready();
            (background.native.clone(), pending)
        });
        let Some(pending) = pending else {
            disconnect_current();
            return;
        };
        if let Some(native) = native {
            for frame in pending {
                if !is_current(&native) {
                    break;
                }
                if let Some(request) = get(&frame, "request")
                    .ok()
                    .and_then(|value| value.as_string())
                {
                    BACKGROUND.with(|b| {
                        for watch in &mut b.borrow_mut().watches {
                            if watch.request == request {
                                watch.queued = false;
                            }
                        }
                    });
                }
                if call(&native, "postMessage", &[frame]).is_err() {
                    disconnect_current();
                    return;
                }
            }
        }
    } else if kind == "changed" && BACKGROUND.with(|b| b.borrow().readiness.can_discard_changed()) {
        if !flow::is_snapshot_frame(message, "changed") {
            disconnect_current();
        }
        return;
    } else if !BACKGROUND.with(|b| b.borrow().readiness.is_ready()) {
        disconnect_current();
        return;
    }
    if browser_background::receive(&message) {
        return;
    }
    if let Some(request) = get(&message, "request")
        .ok()
        .and_then(|value| value.as_string())
        && BACKGROUND.with(|state| state.borrow_mut().stop_requests.remove(&request)) {
            let stopped = get(&message, "stopped")
                .ok()
                .and_then(|value| value.as_f64());
            let failed = get(&message, "failed")
                .ok()
                .and_then(|value| value.as_f64());
            match (kind.as_str(), stopped, failed) {
                ("stop_all", Some(count), Some(0.0)) if count >= 0.0 => {
                    stop_report(
                        &format!("Companion stopped {count} runs."),
                        &format!("{count}"),
                    );
                }
                _ => stop_report("Stop did not reach every run.", "ERR"),
            }
            return;
        }
    if (kind == "error"
        || (kind == "view"
            && get(&message, "ended")
                .ok()
                .and_then(|value| value.as_bool())
                == Some(true)))
        && let Some(request) = get(&message, "request")
            .ok()
            .and_then(|value| value.as_string())
    {
        BACKGROUND.with(|b| {
            b.borrow_mut()
                .watches
                .retain(|watch| watch.request != request)
        });
    }
    let Ok(value) = js_sys::JSON::parse(&raw) else {
        return;
    };
    let panels = BACKGROUND.with(|b| b.borrow().panels.clone());
    for panel in panels.iter().filter(|panel| panel.disconnected.get().is_none()) {
        let _ = call(&panel.port, "postMessage", std::slice::from_ref(&value));
    }
}

// Only an opted-in native host gets the pin shipped with this extension.
// Missing or invalid release data must not stop a normal profile connection.
async fn bundled_release() -> Option<serde_json::Value> {
    let runtime = crate::chrome_api("runtime").ok()?;
    let manifest = call(&runtime, "getManifest", &[]).ok()?;
    let version = get(&manifest, "version").ok()?.as_string()?;
    let url = call(&runtime, "getURL", &["companion-release.json".into()]).ok()?;
    let response = crate::await_call(&js_sys::global(), "fetch", &[url]).await.ok()?;
    if !get(&response, "ok").ok()?.as_bool()? { return None; }
    let text = crate::await_call(&response, "text", &[]).await.ok()?.as_string()?;
    if text.len() > 320 { return None; }
    let record: serde_json::Value = serde_json::from_str(&text).ok()?;
    if record.as_object()?.len() != 5 || record["version"] != version
        || record["wire"] != crate::WIRE_VERSION || !record["target"].is_string()
        || !record["bytes"].is_u64() || !record["sha256"].is_string()
    {
        return None;
    }
    Some(record)
}

fn request_profile(native: JsValue, updates: bool) {
    let lookup = profile::key();
    spawn_local(async move {
        let key = JsFuture::from(lookup)
            .await
            .ok()
            .and_then(|value| value.as_string());
        if !is_current(&native) {
            return;
        }
        let Some(key) = key else {
            disconnect_current();
            return;
        };
        let mut frame = json!({"v":crate::WIRE_VERSION,"kind":"profile","key":key});
        if updates && let Some(record) = bundled_release().await {
            frame["release"] = record;
        }
        let Ok(raw) = serde_json::to_string(&frame) else {
            disconnect_current();
            return;
        };
        if raw.len() > MAX_FRAME {
            disconnect_current();
            return;
        }
        let Ok(value) = js_sys::JSON::parse(&raw) else {
            disconnect_current();
            return;
        };
        let awaiting_ready = BACKGROUND.with(|b| {
            let mut background = b.borrow_mut();
            background
                .native
                .as_ref()
                .is_some_and(|current| Object::is(current, &native))
                && background.readiness.awaiting_ready()
        });
        if !awaiting_ready {
            disconnect_current();
            return;
        }
        if is_current(&native) && call(&native, "postMessage", &[value]).is_err() {
            disconnect_current();
        }
    });
}

fn is_current(native: &JsValue) -> bool {
    BACKGROUND.with(|b| {
        b.borrow()
            .native
            .as_ref()
            .is_some_and(|current| Object::is(current, native))
    })
}

fn disconnect_current() {
    reject(crate::WIRE_VERSION);
}

// Chrome only notifies the other end when we disconnect the port ourselves.
fn reject(version: u8) {
    if let Some(native) = BACKGROUND.with(|b| b.borrow().native.clone()) {
        super::disconnected(version);
        let _ = call(&native, "disconnect", &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::Gate;

    #[test]
    fn ready_requires_profile_reply_but_accepts_legacy_startup() {
        let mut installed = Gate::default();
        installed.connect();
        assert!(installed.select_profile());
        assert!(installed.ready().is_none());
        assert!(installed.awaiting_ready());
        assert!(installed.ready().is_some());

        let mut legacy = Gate::default();
        legacy.connect();
        assert!(legacy.ready().is_some());
    }
}
