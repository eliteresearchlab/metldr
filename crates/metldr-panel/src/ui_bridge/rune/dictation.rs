//! Dictation owns one microphone session. Only a final transcript edits the live draft.
use super::*;

thread_local! {
    static CONTROL: RefCell<Option<Function>> = const { RefCell::new(None) };
}

pub(super) fn install(control: Function) {
    CONTROL.with_borrow_mut(|slot| *slot = Some(control));
}

#[derive(Default)]
pub(super) struct Dictation {
    id: u32,
    phase: Phase,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Waiting(&'static str),
    Offer {
        name: String,
        pack: bool,
    },
    Recording(String),
    Pending {
        words: String,
        message: &'static str,
    },
    Denied,
    Error(String),
}

impl Dictation {
    pub(super) fn recording(&self) -> bool {
        matches!(self.phase, Phase::Recording(_))
    }

    pub(super) fn active(&self) -> bool {
        matches!(
            self.phase,
            Phase::Recording(_) | Phase::Waiting(_) | Phase::Offer { .. } | Phase::Pending { .. }
        )
    }

    pub(super) fn label(&self) -> &'static str {
        match self.phase {
            Phase::Recording(_) => chat_labels::stop_dictation(),
            Phase::Waiting(_) | Phase::Offer { .. } | Phase::Pending { .. } => chat_labels::cancel_dictation(),
            _ => chat_labels::dictate(),
        }
    }

    fn command(&mut self, action: &str) {
        let ok = CONTROL.with_borrow(|slot| {
            slot.as_ref()
                .is_some_and(|control| control.call2(&JsValue::NULL, &action.into(), &self.id.into()).is_ok())
        });
        if !ok {
            self.phase = Phase::Error("Reopen the panel to try dictation again.".into());
        }
    }

    pub(super) fn cancel(&mut self) -> bool {
        if matches!(self.phase, Phase::Idle) {
            return false;
        }
        if self.active() && !matches!(self.phase, Phase::Pending { .. }) {
            self.command("cancel");
        }
        self.phase = Phase::Idle;
        true
    }
}

pub(super) fn press(state: &mut State, tx: &mut Tx) {
    composer::close_menu(state);
    state.tooltip = None;
    let mic = &mut state.dictation;
    if mic.recording() {
        mic.phase = Phase::Waiting("Transcribing…");
        mic.command("stop");
    } else if mic.active() {
        mic.cancel();
        tx.focus("rune-composer-field");
    } else {
        mic.id = mic.id.wrapping_add(1);
        mic.phase = Phase::Waiting("Checking dictation…");
        mic.command("start");
    }
}

pub(super) fn notice(state: &State) -> Option<El> {
    if matches!(state.dictation.phase, Phase::Idle) { return None; }
    let p = state.preferences.palette();
    let typeface = state.preferences.typography();
    let mut actions = row().flex_wrap().gap(4.0);
    let mic = &state.dictation;
    let action = |label: &str, command: &'static str| {
        let button = row()
            .key(format!("dictation-{command}"))
            .min_h(44.0)
            .px(8.0)
            .center()
            .radius(8.0)
            .hover(p.hover)
            .press(p.press)
            .press_scale(theme::PRESS_SCALE)
            .label(label)
            .child(typeface.legend(label).color(p.ink));
        metldr_ui::button::button(button, Default::default(), move |state: &mut State, tx| {
            let mic = &mut state.dictation;
            if let Phase::Pending { words, .. } = &mut mic.phase {
                let words = std::mem::take(words);
                state.dictation.phase = transcript(state, tx, words);
                return;
            }
            mic.phase = Phase::Waiting(if command == "install" {
                "Installing speech pack…"
            } else {
                "Waiting for microphone…"
            });
            mic.command(command);
            tx.focus("rune-dictate");
        })
    };
    let mut line = row().w_full().gap(8.0).center_y();
    let mut buttons = false;
    let text = match &mic.phase {
        Phase::Idle => return None,
        Phase::Recording(name) => {
            line = line.child(
                row()
                    .size(8.0, 8.0)
                    .radius(4.0)
                    .fill(p.red)
                    .cycle(theme::RECORDING)
                    .a11y_hidden(),
            );
            format!("Recording {name}")
        }
        Phase::Waiting(message) => (*message).into(),
        Phase::Offer { name, pack } => {
            buttons = true;
            if *pack {
                actions = actions.child(action("Install speech pack", "install"));
            }
            if name.is_empty() {
                "Install Chrome’s speech pack to dictate on this device.".into()
            } else {
                actions = actions.child(action(&format!("Record with {name}"), "record"));
                format!("When you stop or after one minute, metldr sends audio to {name} for transcription.")
            }
        }
        Phase::Denied => {
            buttons = true;
            actions = actions.child(action("Open site settings", "settings"));
            "Microphone blocked. Allow it for metldr in Chrome, then try again.".into()
        }
        Phase::Pending { message, .. } => {
            buttons = true;
            actions = actions.child(action("Insert transcript", "insert"));
            (*message).into()
        }
        Phase::Error(message) => message.clone(),
    };
    let status = typeface.text(text).wrap().shrink().color(p.ink).role("status");
    Some(
        col()
            .w_full()
            .child(line.child(status))
            .children(buttons.then_some(actions)),
    )
}

fn transcript(state: &mut State, tx: &mut Tx, words: String) -> Phase {
    if words.trim().is_empty() {
        return Phase::Error("No speech detected. Try again.".into());
    }
    if let Err(message) = insert(&mut state.draft, words.trim()) {
        return Phase::Pending { words, message };
    }
    composer::close_menu(state);
    state.draft_changed();
    tx.focus("rune-composer-field");
    Phase::Idle
}

fn insert(draft: &mut TextEdit, words: &str) -> Result<(), &'static str> {
    if draft.preedit.is_some() {
        return Err("Finish typing the current word, then insert the transcript.");
    }
    let at = if draft.anchor <= draft.focus { draft.range().1 } else { draft.range().0 };
    let (before, after) = draft.text.split_at(at);
    let left = before.ends_with(char::is_alphanumeric) && words.starts_with(char::is_alphanumeric);
    let right = after.starts_with(char::is_alphanumeric) && words.ends_with(char::is_alphanumeric);
    let len = words.len() + usize::from(left) + usize::from(right);
    if draft.text.len() + len > metldr_conversation::MAX_QUESTION_BYTES {
        return Err("Shorten the draft to make room for the transcript.");
    }
    let mut text = String::with_capacity(len);
    if left {
        text.push(' ');
    }
    text.push_str(words);
    if right {
        text.push(' ');
    }
    // Collapse any selection without removing it. One undo removes just the transcript.
    draft.set_caret(at);
    draft.paste(&text);
    Ok(())
}

#[wasm_bindgen]
pub fn rune_chat_dictation(id: u32, event: String, detail: String) {
    HOST.with_borrow(|host| {
        if let Some(host) = host {
            host.update(move |state, tx| {
                if state.dictation.id != id || !state.dictation.active() {
                    return;
                }
                state.tooltip = None;
                state.dictation.phase = match event.as_str() {
                    "offer" | "pack" => Phase::Offer {
                        name: detail,
                        pack: event == "pack",
                    },
                    "recording" => Phase::Recording(detail),
                    "checking" => Phase::Waiting("Checking dictation…"),
                    "processing" => Phase::Waiting("Transcribing…"),
                    "permission" => Phase::Waiting("Check the microphone in the new tab."),
                    "denied" => Phase::Denied,
                    "cancel" => Phase::Idle,
                    "text" => transcript(state, tx, detail),
                    _ => Phase::Error(detail),
                };
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_consent_is_clear_of_the_prompt() {
        for width in [310.0, 340.0, 720.0] {
            let mut state = State::default();
            state.dictation.phase = Phase::Offer { name: "Ollama".into(), pack: true };
            let mut rt = ::rune::Runtime::new(state, |s, cx| composer::view(s, cx, false).0,
                (width, 500.0), ::rune::Env::default());
            rt.frame(0.0);
            let rect = |key| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap().rect;
            let [x, y, w, h] = rect("dictation-record");
            let field = rect("rune-composer-field");
            assert!(h >= 44.0 && x + w <= width && y + h <= field[1], "{width}: {x} {y} {w} {h}, {field:?}");
            rt.pointer_down(x + w / 2.0, y + h / 2.0);
            rt.pointer_up(x + w / 2.0, y + h / 2.0);
            rt.frame(0.1);
            assert!(!matches!(rt.state.dictation.phase, Phase::Offer { .. }));
        }
    }

    #[test]
    fn speech_preserves_selected_unicode_and_overflow_preserves_the_draft() {
        let mut state = State::default();
        let mut tx = Tx::default();
        state.dictation.phase = Phase::Recording("on this device".into());
        state.clear_draft();
        assert!(state.dictation.recording());
        let full = "x".repeat(metldr_conversation::MAX_QUESTION_BYTES);
        state.replace_draft(&full);
        let Phase::Pending { words, .. } = transcript(&mut state, &mut tx, " three ".into()) else { panic!() };
        assert_eq!(state.draft.text, full);
        state.replace_draft("one 🦀two");
        state.draft.preedit = Some(("a".into(), None));
        let Phase::Pending { words, .. } = transcript(&mut state, &mut tx, words) else { panic!() };
        assert_eq!(state.draft.text, "one 🦀two");
        state.draft.preedit = None;
        state.draft.set_selection(0, "one 🦀".len());
        assert!(matches!(transcript(&mut state, &mut tx, words), Phase::Idle));
        assert_eq!(state.draft.text, "one 🦀three two");
    }
}
