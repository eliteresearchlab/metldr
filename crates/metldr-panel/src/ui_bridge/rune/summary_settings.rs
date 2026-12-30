//! The page summary settings: when a page summarizes on its own, how long a page must be first,
//! and the sites always or never summarized. They live in `chrome.storage.local.summaryPrefs`,
//! which the service worker's summary gate reads (`metldr_core::decide::summary`).

use super::*;
use ::rune::{El, TextEdit, col, row};
use metldr_core::decide::summary::Prefs;

const KEY: &str = "summaryPrefs";
/// Each mode as stored, and its label.
const MODES: [(&str, &str, &str); 3] = [
    ("manual", "Manual", "Only when you ask."),
    ("smart", "Smart", "Summarize articles. Ask first when unsure."),
    ("auto", "Automatic", "Summarize articles. Skip other pages."),
];

/// What a save did: nothing yet, saved, or why it could not.
#[derive(Clone, PartialEq)]
enum Saved {
    Idle,
    Done,
    Failed,
    LoadFailed,
    Saving,
    Invalid,
}

/// What arrived since the last frame: settings read or written, and a save's result.
#[derive(Default)]
struct Inbox {
    prefs: Option<Result<Prefs, ()>>,
    saved: Option<bool>,
}

pub(super) struct SummarySettings {
    inbox: Rc<RefCell<Inbox>>,
    /// The settings as stored, once read.
    stored: Option<Prefs>,
    pub(super) mode: String,
    min_words: TextEdit,
    allow: TextEdit,
    deny: TextEdit,
    saved: Saved,
}

impl Default for SummarySettings {
    fn default() -> Self {
        Self {
            inbox: Rc::default(),
            stored: None,
            mode: Prefs::default().mode,
            min_words: TextEdit::default(),
            allow: TextEdit::default(),
            deny: TextEdit::default(),
            saved: Saved::Idle,
        }
    }
}

/// A list typed one site per line or comma separated.
fn sites(text: &str) -> Vec<String> {
    text.split(['\n', ','])
        .map(str::trim)
        .filter(|site| !site.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(super) async fn stored() -> Result<Prefs, ()> {
    let value = store::value(KEY).await.map_err(|_| ())?;
    Ok(Prefs::from_stored(&gateway::json_of(&value).unwrap_or_default()))
}

/// Reads the stored settings into a form's inbox.
pub(super) struct Loader(Rc<RefCell<Inbox>>);

impl Loader {
    pub(super) fn load(&self, wake: Option<::rune::Waker>) {
        let inbox = Rc::clone(&self.0);
        spawn_local(async move {
            let prefs = stored().await;
            inbox.borrow_mut().prefs = Some(prefs);
            if let Some(wake) = &wake {
                wake();
            }
        });
    }
}

impl SummarySettings {
    /// Reads the stored settings; `wake` redraws once they arrive.
    pub(super) fn load(&self, wake: Option<::rune::Waker>) {
        self.loader().load(wake);
    }

    /// A handle that reads the stored settings into this form, for a listener to keep.
    pub(super) fn loader(&self) -> Loader {
        Loader(Rc::clone(&self.inbox))
    }

    /// Takes what arrived since the last frame into the form; true when anything did.
    pub(super) fn poll(&mut self) -> bool {
        let Inbox { prefs, saved } = std::mem::take(&mut *self.inbox.borrow_mut());
        match saved {
            Some(true) => self.saved = Saved::Done,
            Some(false) => self.saved = Saved::Failed,
            None => {}
        }
        let Some(prefs) = prefs else { return saved.is_some() };
        let Ok(prefs) = prefs else {
            self.saved = Saved::LoadFailed;
            return true;
        };
        if self.saved == Saved::LoadFailed { self.saved = Saved::Idle; }
        self.mode.clone_from(&prefs.mode);
        let words = format!("{}", prefs.min_auto_words);
        for (edit, text) in [(&mut self.min_words, words), (&mut self.allow, prefs.allowlist.join("\n")), (&mut self.deny, prefs.denylist.join("\n"))] {
            if edit.text != text {
                edit.replace_text(&text);
            }
        }
        self.stored = Some(prefs);
        true
    }

    /// The form as settings to store, or why it cannot be.
    fn prefs(&self) -> Result<Prefs, ()> {
        let words = self.min_words.text.trim();
        let min_auto_words = match words.parse::<f64>() {
            Ok(n) if n.is_finite() && n >= 0.0 => n.round(),
            _ => return Err(()),
        };
        let base = self.stored.clone().unwrap_or_default();
        Ok(Prefs {
            mode: self.mode.clone(),
            allowlist: sites(&self.allow.text),
            denylist: sites(&self.deny.text),
            min_auto_words,
            min_prompt_words: base.min_prompt_words,
        })
    }

    fn save(&mut self, prefs: Prefs, wake: Option<::rune::Waker>) {
        if self.saved == Saved::Saving { return; }
        self.saved = Saved::Saving;
        let inbox = Rc::clone(&self.inbox);
        spawn_local(async move {
            let written = match serde_json::to_value(&prefs).ok().and_then(|v| crate::flow::json_value(&v).ok()) {
                Some(value) => store::keep(&[(KEY, value)]).await.is_ok(),
                None => false,
            };
            let mut inbox = inbox.borrow_mut();
            inbox.saved = Some(written);
            if written {
                inbox.prefs = Some(Ok(prefs));
            }
            drop(inbox);
            if let Some(wake) = &wake {
                wake();
            }
        });
    }

    pub(super) fn saved_mode(&self) -> &'static str {
        let Some(prefs) = &self.stored else { return if self.saved == Saved::LoadFailed { "Unavailable" } else { "Loading…" }; };
        MODES.iter().find(|m| m.0 == prefs.mode).map_or("Manual", |m| m.1)
    }

    pub(super) fn view(&self, s: &State, width: f32) -> El {
        if self.saved == Saved::LoadFailed {
            return col().w_full().gap(d::HINT).child(rows::status(s, "Couldn’t load summary settings.", true))
                .child(rows::action(s, "summary-retry", "Retry", false, true, Cue::Press, |s, _| {
                    s.page_tools.summaries.saved = Saved::Idle;
                    s.page_tools.summaries.load(s.page_tools.wake());
                }).self_start());
        }
        let Some(stored) = &self.stored else { return rows::status(s, "Loading…", false); };
        let enabled = self.saved != Saved::Saving;
        let t = s.preferences.typography();
        let radios = MODES.iter().map(|&(value, label, hint)| {
            rows::radio(s, format!("summary-mode-{value}"), label, hint, self.mode == value, enabled, move |s, _| {
                s.sound(Cue::Press);
                s.destination = Some(Destination::Summaries);
                s.page_tools.summaries.mode = value.into();
                s.page_tools.summaries.saved = Saved::Idle;
            })
        });
        let modes = metldr_ui::choice::radio_group(rows::list(s, radios).key("summary-mode"),
            "When to summarize", Default::default());
        let input = |key: &'static str, edit: &TextEdit, height, get: fn(&mut State) -> &mut TextEdit| {
            rows::input(s, key, edit, height, get).disabled(!enabled)
                .on_input_change(|s: &mut State, _| {
                    s.destination = Some(Destination::Summaries);
                    s.page_tools.summaries.saved = Saved::Idle;
                })
        };
        let invalid = matches!(self.saved, Saved::Invalid).then_some("Enter zero or more words.");
        let words = rows::field(s, "Minimum words", input("summary-min-words", &self.min_words, d::TARGET,
            |s| &mut s.page_tools.summaries.min_words).align(::rune::Align::End), d::NUMBER, None, invalid);
        let side = width >= d::SITE_COLUMNS;
        let sites = |label, hint: &str, input: El| {
            let title = t.legend(label).font(d::action(t));
            let mut caption = col().w_full().gap(d::HINT).child(title).child(rows::hint(s, hint));
            if side { caption = caption.min_h(d::action(t).line_px() + d::HINT + 2.0 * d::hint(t).line_px()); }
            rows::field(s, label, input.description(hint), d::SITES, Some(caption), None)
        };
        let a = format!("Minimum of {} words in Smart and Automatic.", stored.min_prompt_words);
        let allow = sites("Priority sites", &a, input("summary-allow", &self.allow, d::SITES, |s| &mut s.page_tools.summaries.allow));
        let deny = sites("Excluded sites", "Never summarize these, even when you ask.", input("summary-deny", &self.deny, d::SITES, |s| &mut s.page_tools.summaries.deny));
        let lists = if side { row().gap(d::INSET).child(allow.grow(1.0)).child(deny.grow(1.0)) }
            else { col().gap(d::FIELD_GAP).child(allow).child(deny) };
        let sites = col().w_full().gap(d::PAD).child(lists.w_full())
            .child(rows::hint(s, "Enter parts of URLs, one per line or separated by commas."));
        let save = rows::pending(rows::action(s, "summary-save", if enabled { "Save" } else { "Saving…" }, true, enabled, Cue::Pulse, |s, tx| {
            let wake = s.page_tools.wake();
            let draft = &mut s.page_tools.summaries;
            match draft.prefs() {
                Ok(prefs) => draft.save(prefs, wake),
                Err(_) => { draft.saved = Saved::Invalid; tx.focus("summary-min-words"); }
            }
        }).label("Save summary settings"), !enabled);
        let reset = rows::action(s, "summary-reset", "Restore defaults", false, enabled, Cue::Release, |s, _| {
            s.confirm = Some(rows::Confirm {
                key: "summary-reset".into(), title: "Restore summary defaults?".into(),
                detail: Some("This replaces both site lists and your summary settings."), verb: "Restore defaults",
                run: Box::new(|s, _| s.page_tools.summaries.save(Prefs::default(), s.page_tools.wake())),
            });
        }).has_popup("dialog");
        let mut actions = col().w_full().gap(d::HINT).child(rows::actions(reset, save));
        match self.saved {
            Saved::Done => actions = actions.child(rows::status(s, "Summary settings saved.", false)),
            Saved::Failed => actions = actions.child(rows::status(s, "Couldn’t save summary settings. Try again.", true)),
            _ => {}
        }
        col().key("summary-settings").w_full().gap(d::GROUP)
            .child(modes).child(words).child(sites).child(actions).child(s.page_tools.cache(s))
    }
}
