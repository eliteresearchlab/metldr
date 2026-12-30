//! Settings for the page tools: the word popup, the dictionaries it reads offline, the cached
//! page summaries and the guide. The dictionaries belong to the service worker, which downloads
//! them; this shows what it reports and asks it for changes.

use super::*;
use ::rune::{El, col};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use wasm_bindgen::closure::Closure;

const POPUP: &str = "wordPopupEnabled";
/// The model gateway's settings in the core (`metldr.gateway`): routes the setup page saves.
const ROUTES: &str = "metldr.gateway";
/// The page summary settings' key (summary_settings.rs).
const SUMMARY_PREFS: &str = "summaryPrefs";
/// The service worker's dictionary keys; a change to any of them is a new state to show.
const DICTIONARY_KEYS: [&str; 4] = [
    metldr_core::gateway::DATA_USE.0,
    "dictDownloadProgress",
    "downloadingLanguages",
    "selectedLanguages",
];

#[derive(Default, serde::Deserialize)]
struct Dictionaries {
    languages: Vec<Language>,
    selected: Vec<String>,
    downloaded: Vec<String>,
    /// Each running download's percent.
    progress: BTreeMap<String, u8>,
}

#[derive(serde::Deserialize)]
struct Language {
    code: String,
    name: String,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum ModelState {
    Checking,
    #[default]
    Available,
    Downloading,
    Ready,
    Failed,
}

const MODELS: [(&str, &str, &str, &str); 2] = [
    ("search", "Search by meaning", "Find related wording in saved pages and emails.", "8 MB"),
    ("languages", "Language detection", "Identify the language of a selected word from its context.", "5.2 MB"),
];

#[derive(Default)]
struct Inbox {
    models: [Option<ModelState>; 2],
    /// The model routes' settings changed (the setup page saved one).
    routes: Option<Value>,
    popup: Option<bool>,
    popup_result: Option<Result<bool, bool>>,
    reply: Option<(Value, bool)>,
    dictionaries: Option<Dictionaries>,
    cleared: Option<bool>,
}

#[derive(Default)]
pub(super) struct PageTools {
    models: [ModelState; 2],
    inbox: Rc<RefCell<Inbox>>,
    wake: Option<::rune::Waker>,
    listener: Option<(JsValue, Closure<dyn FnMut(JsValue, JsValue)>)>,
    popup: Option<bool>,
    saving: bool,
    retry_popup: Option<bool>,
    changing: bool,
    download_notice: Option<String>,
    failed: Option<Value>,
    clearing: bool,
    dictionaries: Option<Dictionaries>,
    /// The last clear of the cached summaries: whether it worked.
    cleared: Option<bool>,
    pub(super) summaries: super::summary_settings::SummarySettings,
    pub(super) prompts: prompts::Prompts,
    pub(super) notes: notes::Notes,
}

impl Drop for PageTools {
    fn drop(&mut self) {
        if let Some((event, callback)) = self.listener.take() {
            let _ = crate::call(&event, "removeListener", &[callback.as_ref().clone()]);
        }
    }
}

impl PageTools {
    /// Reads the word popup setting and the dictionaries, and follows their changes. Reading
    /// the dictionaries resumes chosen downloads after acceptance.
    pub(super) fn setup(&mut self, wake: ::rune::Waker, consent: Rc<std::cell::Cell<u64>>) {
        self.wake = Some(wake);
        self.summaries.load(self.wake.clone());
        let Ok(event) = crate::chrome_api("storage").and_then(|s| crate::get(&s, "onChanged"))
        else {
            return;
        };
        let (inbox, wake) = (Rc::clone(&self.inbox), self.wake.clone());
        let summaries = self.summaries.loader();
        let prompts = self.prompts.loader();
        prompts.load(self.wake.clone());
        let notes = self.notes.loader();
        notes.load(self.wake.clone());
        let callback =
            Closure::<dyn FnMut(JsValue, JsValue)>::new(move |changes: JsValue, area: JsValue| {
                if area.as_string().as_deref() != Some("local") {
                    return;
                }
                let has = |key: &str| crate::get(&changes, key).is_ok_and(|v| !v.is_undefined());
                let new_value = |key: &str| crate::get(&changes, key).and_then(|c| crate::get(&c, "newValue"));
                if has(crate::store::ACCEPTED.0) {
                    consent.set(consent.get().wrapping_add(1));
                }
                if has(POPUP) {
                    let on = new_value(POPUP);
                    inbox.borrow_mut().popup =
                        Some(on.ok().and_then(|v| v.as_bool()) != Some(false));
                    if let Some(wake) = &wake {
                        wake();
                    }
                }
                if has(ROUTES) {
                    let saved = new_value(ROUTES);
                    let preferred = saved.and_then(|s| crate::get(&s, "preferred"));
                    let route = preferred.ok().and_then(|value| gateway::json_of(&value));
                    inbox.borrow_mut().routes = Some(route.unwrap_or_default());
                    if let Some(wake) = &wake {
                        wake();
                    }
                }
                if has(prompts::KEY) {
                    prompts.load(wake.clone());
                }
                if has(metldr_core::page::NOTES) {
                    notes.load(wake.clone());
                }
                if has(crate::schedule::KEY) {
                    let text = new_value(crate::schedule::KEY).ok().and_then(|value| value.as_string());
                    tasks::schedules::changed(text);
                }
                if has(crate::schedule::NOTIFY_KEY) {
                    let opted_in = new_value(crate::schedule::NOTIFY_KEY).is_ok_and(|value| value.as_bool() == Some(true));
                    tasks::schedules::notifications_changed(opted_in);
                }
                if has(SUMMARY_PREFS) {
                    summaries.load(wake.clone());
                }
                if DICTIONARY_KEYS.iter().any(|key| has(key)) {
                    ask(
                        &inbox,
                        wake.clone(),
                        json!({"type": "DICTIONARY", "action": "state"}),
                    );
                }
            });
        if crate::call(&event, "addListener", &[callback.as_ref().clone()]).is_ok() {
            self.listener = Some((event, callback));
        }
        self.update_popup(None);
        ask(
            &self.inbox,
            self.wake.clone(),
            json!({"type": "DICTIONARY", "action": "state"}),
        );
    }

    /// The preferred route when setup changed in this or another tab.
    pub(super) fn take_preferred(&mut self) -> Option<Value> {
        self.inbox.borrow_mut().routes.take()
    }

    /// What redraws the panel once a request answers.
    pub(super) fn wake(&self) -> Option<::rune::Waker> {
        self.wake.clone()
    }

    pub(super) fn poll(&mut self, tx: &mut Tx, page: Option<Destination>) -> bool {
        let forms = self.summaries.poll() | self.notes.poll() | self.prompts.poll(tx, page == Some(Destination::Prompts));
        let mut inbox = self.inbox.borrow_mut();
        let models_changed = inbox.models.iter().any(Option::is_some);
        for (state, result) in self.models.iter_mut().zip(&mut inbox.models) {
            if let Some(next) = result.take() { *state = next; }
        }
        let changed = models_changed || inbox.popup.is_some() || inbox.dictionaries.is_some() || inbox.cleared.is_some()
            || inbox.popup_result.is_some() || inbox.reply.is_some();
        self.popup = inbox.popup.take().or(self.popup);
        if let Some(result) = inbox.popup_result.take() {
            self.saving = false;
            self.retry_popup = result.err();
            self.popup = result.ok().or(self.popup);
        }
        if let Some((request, ok)) = inbox.reply.take() {
            self.changing = false;
            if request["action"] == "delete" && page == Some(Destination::Dictionaries) {
                let found = inbox.dictionaries.as_ref().or(self.dictionaries.as_ref());
                if let Some(lang) = found.and_then(|d| d.languages.iter().find(|l| request["code"] == l.code)) {
                    tx.focus(format!("page-tools-language-{}", lang.code));
                } else { tx.focus("settings-up"); }
            }
            self.failed = (!ok).then_some(request);
        }
        if let Some(dictionaries) = inbox.dictionaries.take() {
            if let Some(old) = &self.dictionaries {
                self.download_notice = dictionaries.languages.iter().find_map(|l| {
                    if dictionaries.downloaded.contains(&l.code) && !old.downloaded.contains(&l.code) {
                        Some(format!("{}, Ready", l.name))
                    } else if dictionaries.progress.contains_key(&l.code) && !old.progress.contains_key(&l.code) {
                        Some(format!("Downloading {}…", l.name))
                    } else { None }
                });
            }
            self.dictionaries = Some(dictionaries);
            if self.failed.as_ref().is_some_and(|r| r["action"] == "state") { self.failed = None; }
        }
        if let Some(cleared) = inbox.cleared.take() {
            self.clearing = false;
            self.cleared = Some(cleared);
        }
        changed || forms
    }

    fn update_popup(&mut self, choice: Option<bool>) {
        self.saving = true;
        let (inbox, wake) = (Rc::clone(&self.inbox), self.wake());
        spawn_local(async move {
            let result = match choice {
                Some(on) => store::keep(&[(POPUP, on.into())]).await.map(|_| on),
                None => store::value(POPUP).await.map(|v| v.as_bool() != Some(false)),
            };
            inbox.borrow_mut().popup_result = Some(result.map_err(|_| choice.unwrap_or(true)));
            if let Some(wake) = wake { wake(); }
        });
    }

    pub(super) fn lookup(&self, s: &State) -> El {
        let toggle = rows::switch(s, "page-tools-popup", "Look up selected words", self.popup.unwrap_or(true),
            !self.saving && self.popup.is_some(), |s, on, _| {
                s.sound(Cue::Press);
                s.page_tools.update_popup(Some(on));
            }).busy(self.saving);
        let Some(on) = self.retry_popup else { return toggle; };
        col().w_full().child(toggle).child(rows::status(s, "Couldn’t change word lookup.", true))
            .child(rows::action(s, "lookup-retry", "Retry", false, !self.saving, Cue::Press,
                move |s, _| s.page_tools.update_popup(s.page_tools.popup.map(|_| on))).self_start())
    }

    pub(super) fn first_language(&self) -> String {
        self.dictionaries.as_ref().and_then(|d| d.languages.first())
            .map_or_else(|| "settings-back".into(), |l| format!("page-tools-language-{}", l.code))
    }

    pub(super) fn selection(&self) -> String {
        let Some(found) = &self.dictionaries else { return "Loading…".into(); };
        match found.selected.as_slice() {
            [] => "None".into(),
            [code] => found.languages.iter().find(|l| l.code == *code).map_or(code, |l| &l.name).clone(),
            codes => format!("{} selected", codes.len()),
        }
    }

    fn dictionary(&mut self, request: Value) {
        if self.changing { return; }
        self.changing = request["action"] != "state";
        self.failed = None;
        ask(&self.inbox, self.wake(), request);
    }

    fn clear_summaries(&mut self) {
        self.clearing = true;
        self.cleared = None;
        let (inbox, wake) = (Rc::clone(&self.inbox), self.wake());
        spawn_local(async move {
            let reply = gateway::ask_extension(&json!({"type": "CLEAR_SUMMARY_CACHE"})).await;
            inbox.borrow_mut().cleared = Some(reply.is_some_and(|r| r["ok"] == true));
            if let Some(wake) = wake { wake(); }
        });
    }

    pub(super) fn cache(&self, s: &State) -> El {
        let key = "page-tools-clear";
        let label = if self.clearing { "Clearing…" } else { "Clear cached summaries" };
        let clear = rows::pending(rows::danger(s, key, label, !self.clearing, move |s, _| {
            s.confirm = Some(rows::Confirm {
                key: key.into(), title: "Clear cached summaries?".into(),
                detail: Some("This also clears the search index for pages, PDFs and Gmail. Saved chats and Gmail summaries stay."),
                verb: "Clear",
                run: Box::new(|s, _| s.page_tools.clear_summaries()),
            });
        }).has_popup("dialog"), self.clearing);
        col().w_full().gap(d::HINT).child(rows::list(s, [clear])).children(self.cleared.map(|ok| {
            rows::status(s, if ok { "Cached summaries cleared." } else { "Couldn’t clear cached summaries. Try again." }, !ok)
        }))
    }

    pub(super) fn check_models(&mut self) {
        if self.models.iter().any(|state| matches!(state, ModelState::Checking | ModelState::Downloading)) { return; }
        self.models.fill(ModelState::Checking);
        let (inbox, wake) = (Rc::clone(&self.inbox), self.wake.clone());
        spawn_local(async move {
            let reply = gateway::ask_extension(&json!({"type": "MODEL_STATUS"})).await;
            inbox.borrow_mut().models = MODELS.map(|(name, ..)| {
                Some(if reply.as_ref().is_some_and(|r| r[name] == true) {
                    ModelState::Ready
                } else {
                    ModelState::Available
                })
            });
            if let Some(wake) = wake { wake(); }
        });
    }

    fn download_model(&mut self, i: usize) {
        if !matches!(self.models[i], ModelState::Available | ModelState::Failed) { return; }
        self.models[i] = ModelState::Downloading;
        let (inbox, wake) = (Rc::clone(&self.inbox), self.wake.clone());
        spawn_local(async move {
            let request = json!({"type": "MODEL_DOWNLOAD", "model": MODELS[i].0});
            let answer = gateway::ask_extension(&request).await;
            inbox.borrow_mut().models[i] = Some(if answer.is_some_and(|r| r["ok"] == true) {
                ModelState::Ready
            } else {
                ModelState::Failed
            });
            if let Some(wake) = wake { wake(); }
        });
    }

    pub(super) fn offline_models(&self, s: &State) -> El {
        use ModelState::*;
        let mut out = col().w_full().gap(d::GROUP)
            .child(rows::hint(s, "Downloads come from huggingface.co. Both models run on this device."));
        for (i, (name, title, detail, size)) in MODELS.into_iter().enumerate() {
            let state = self.models[i];
            let label = match state {
                Checking => "Checking…".into(),
                Downloading => "Downloading…".into(),
                Ready => "Installed".into(),
                Failed => format!("Retry download · {size}"),
                Available => format!("Download · {size}"),
            };
            let enabled = matches!(state, Available | Failed);
            let button = rows::action(s, format!("offline-{name}"), &label, true, enabled, Cue::Press,
                move |s, _| s.page_tools.download_model(i)).label(format!("{label}, {title}")).self_start();
            let explanation = rows::hint(s, detail);
            let body = col().w_full().gap(d::HINT).child(explanation)
                .child(rows::pending(button, matches!(state, Checking | Downloading)))
                .children((state == Failed).then(|| rows::status(s, "Couldn’t download or verify this model.", true)));
            out = out.child(rows::group(s, title, 2, body));
        }
        out
    }

    pub(super) fn dictionaries(&self, s: &State) -> El {
        let mut out = col().w_full().gap(d::HINT).child(rows::hint(s, "Turning on a language downloads its dictionary."));
        if let Some(request) = &self.failed {
            let language = self.dictionaries.as_ref().and_then(|f| f.languages.iter().find(|l| request["code"] == l.code));
            let error = language.map_or_else(|| "Couldn’t load dictionaries.".into(), |l| format!("Couldn’t update {}.", l.name));
            let request = request.clone();
            out = out.child(rows::status(s, error, true)).child(rows::action(s, "dictionary-retry", "Retry", false, true,
                Cue::Press, move |s, _| s.page_tools.dictionary(request.clone())).self_start());
        }
        let Some(found) = &self.dictionaries else {
            return out.children(self.failed.is_none().then(|| rows::status(s, "Loading dictionaries…", false)));
        };
        if found.languages.is_empty() { return out.child(rows::status(s, "No dictionaries available.", false)); }
        if let Some(notice) = &self.download_notice {
            out = out.child(rows::status(s, notice, false).absolute(0.0, 0.0).size(1.0, 1.0)
                .color(s.preferences.palette().surface.alpha(0.0)));
        }
        let languages = found.languages.iter().map(|l| {
            let code = l.code.clone();
            let ready = found.downloaded.contains(&code);
            let label = match found.progress.get(&code) {
                Some(n) => format!("{}, {n}%", l.name),
                None if ready => format!("{}, Ready", l.name),
                None => l.name.clone(),
            };
            let switch = rows::switch(s, format!("page-tools-language-{code}"), &label, found.selected.contains(&code),
                !self.changing, move |s, on, _| {
                    s.sound(Cue::Press);
                    s.page_tools.dictionary(json!({"type":"DICTIONARY", "action":"select", "code":code, "on":on}));
                }).busy(self.changing);
            if !ready { return ::rune::row().w_full().child(switch.grow(1.0)); }
            let key = format!("page-tools-delete-{}", l.code);
            let title = format!("Delete the {} dictionary?", l.name);
            let code = l.code.clone();
            let delete = rows::danger(s, key.clone(), "Delete", !self.changing, move |s, _| {
                let code = code.clone();
                s.confirm = Some(rows::Confirm {
                    key: key.clone(), title: title.clone(), detail: None, verb: "Delete",
                    run: Box::new(move |s, tx| {
                        tx.focus(format!("page-tools-language-{code}"));
                        s.page_tools.dictionary(json!({"type":"DICTIONARY", "action":"delete", "code":code, "on":false}));
                    }),
                });
            }).label(format!("Delete {} dictionary", l.name)).has_popup("dialog");
            rows::entry(switch, delete)
        });
        out.child(rows::list(s, languages).key("page-tools-dictionaries").role("region").label("Dictionaries"))
    }
}

fn ask(inbox: &Rc<RefCell<Inbox>>, wake: Option<::rune::Waker>, request: Value) {
    let inbox = Rc::clone(inbox);
    spawn_local(async move {
        let reply = gateway::ask_extension(&request).await.and_then(|r| serde_json::from_value::<Dictionaries>(r).ok());
        let mut inbox = inbox.borrow_mut();
        if let Some(found) = reply {
            inbox.dictionaries = Some(found);
            if request["action"] != "state" { inbox.reply = Some((request, true)); }
        } else {
            inbox.reply = Some((request, false));
        }
        drop(inbox);
        if let Some(wake) = wake { wake(); }
    });
}
