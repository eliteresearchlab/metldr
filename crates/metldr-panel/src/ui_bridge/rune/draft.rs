//! Restore an unsent prompt only to the chat it came from.
use metldr_conversation::valid_question;
use std::cell::Cell;
use wasm_bindgen::{JsCast, closure::Closure};

const KEY: &str = "metldr:review-draft";

#[derive(serde::Serialize, serde::Deserialize)]
struct Draft {
    store: String,
    conversation: String,
    text: String,
}

impl Draft {
    fn for_chat(self, store: &str, conversation: &str) -> Option<String> {
        (self.belongs_to(store, conversation) && valid_question(&self.text)).then_some(self.text)
    }

    fn belongs_to(&self, store: &str, conversation: &str) -> bool {
        self.store == store && self.conversation == conversation
    }
}

thread_local! {
    static PENDING: Cell<Option<(i32, Draft)>> = const { Cell::new(None) };
    static SAVE: Closure<dyn FnMut()> = Closure::new(flush);
}

pub(super) fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

fn key(store: &str, conversation: &str) -> std::borrow::Cow<'static, str> {
    // Companion conversation IDs include the store. Ordinary page chats share a prompt.
    if store != BROWSER.0 || crate::projects::is_project_key(conversation) {
        format!("{KEY}:{conversation}").into()
    } else {
        KEY.into()
    }
}

fn read(storage: &web_sys::Storage, key: &str) -> Option<Draft> {
    serde_json::from_str(&storage.get_item(key).ok()??).ok()
}

/// Where browser only chat keeps its question: one, whichever page is open.
pub(super) const BROWSER: (&str, &str) = ("browser", "");

pub(super) fn restore((store, conversation): (&str, &str)) -> Option<String> {
    let storage = storage()?;
    let slot = key(store, conversation);
    let saved = read(&storage, &slot).or_else(|| {
        // Earlier versions kept the last companion draft in the shared slot.
        (store != BROWSER.0).then(|| read(&storage, KEY)).flatten()
    });
    saved?.for_chat(store, conversation)
}

pub(super) fn close_chat(store: &str, conversation: &str) {
    remove(store, conversation);
    super::collect::forget(&super::collect::companion_key(store, conversation));
}

pub(super) fn forget_project(chat: &str) -> Result<(), wasm_bindgen::JsValue> {
    if !crate::projects::is_project_key(chat) { return Err(wasm_bindgen::JsValue::NULL); }
    forget(BROWSER.0, chat, chat)
}

pub(super) fn forget_companion(store: &str, conversation: &str) -> Result<(), wasm_bindgen::JsValue> {
    forget(store, conversation, &super::collect::companion_key(store, conversation))
}

fn forget(store: &str, conversation: &str, rows: &str) -> Result<(), wasm_bindgen::JsValue> {
    if let Some((timer, draft)) = PENDING.take() {
        if draft.belongs_to(store, conversation) {
            if let Some(window) = web_sys::window() { window.clear_timeout_with_handle(timer); }
        } else {
            PENDING.set(Some((timer, draft)));
        }
    }
    let storage = storage().ok_or(wasm_bindgen::JsValue::NULL)?;
    remove_saved(&storage, store, conversation)?;
    super::collect::forget_from(&storage, rows)
}

fn remove(store: &str, conversation: &str) {
    let Some(storage) = storage() else { return };
    let _ = remove_saved(&storage, store, conversation);
}

fn remove_saved(storage: &web_sys::Storage, store: &str, conversation: &str) -> Result<(), wasm_bindgen::JsValue> {
    let slot = key(store, conversation);
    if slot != KEY {
        storage.remove_item(&slot)?;
    }
    if (slot == KEY || store != BROWSER.0)
        && read(storage, KEY).is_some_and(|d| d.belongs_to(store, conversation))
    {
        storage.remove_item(KEY)?;
    }
    Ok(())
}

fn take() -> Option<Draft> {
    let (timer, draft) = PENDING.take()?;
    web_sys::window()?.clear_timeout_with_handle(timer);
    Some(draft)
}

pub(super) fn flush() {
    if let Some(draft) = take()
        && let Some(storage) = storage()
        && let Ok(value) = serde_json::to_string(&draft)
        && storage.set_item(&key(&draft.store, &draft.conversation), &value).is_err()
    {
        // A full store must not bring back an earlier version of this question.
        remove(&draft.store, &draft.conversation);
    }
}

pub(super) fn changed((store, conversation): (&str, &str), text: &str) {
    if !valid_question(text) {
        take();
        return remove(store, conversation);
    }
    let Some(window) = web_sys::window() else { return };
    // A save already on its way takes the newer text, so steady typing is saved too.
    let waiting = PENDING.take().map(|(timer, _)| timer);
    let timer = waiting.or_else(|| SAVE.with(|save| {
        window.set_timeout_with_callback_and_timeout_and_arguments_0(save.as_ref().unchecked_ref(), 350).ok()
    }));
    if let Some(timer) = timer {
        let draft = Draft {
            store: store.into(),
            conversation: conversation.into(),
            text: text.into(),
        };
        PENDING.set(Some((timer, draft)));
    }
}

#[test]
fn restore_only_the_matching_chats_bounded_question() {
    assert_ne!(key("one", "one:1"), key("one", "one:2"));
    assert_ne!(key("one", "one:1"), KEY);
    assert_eq!(key(BROWSER.0, BROWSER.1), KEY);
    let draft = |text: &str| Draft {
        store: "one".into(),
        conversation: "chat".into(),
        text: text.into(),
    };
    assert_eq!(draft("why?").for_chat("one", "chat").as_deref(), Some("why?"));
    assert!(draft("why?").for_chat("two", "chat").is_none());
    assert!(draft("why?").for_chat("one", "other").is_none());
    let long = "é".repeat(metldr_conversation::MAX_QUESTION_BYTES / 2 + 1);
    assert!(draft(&long).for_chat("one", "chat").is_none());
}
