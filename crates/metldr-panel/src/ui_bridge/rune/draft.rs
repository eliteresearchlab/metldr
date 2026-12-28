//! A single unsent prompt, shared across reloads and browser restarts.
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

fn read(storage: &web_sys::Storage) -> Option<Draft> {
    serde_json::from_str(&storage.get_item(KEY).ok()??).ok()
}

/// Where browser only chat keeps its question: one, whichever page is open.
pub(super) const BROWSER: (&str, &str) = ("browser", "");

pub(super) fn restore((store, conversation): (&str, &str)) -> Option<String> {
    read(&storage()?)?.for_chat(store, conversation)
}

pub(super) fn close_chat(store: &str, conversation: &str) {
    remove(store, conversation);
    super::collect::forget(&super::collect::companion_key(store, conversation));
}

fn remove(store: &str, conversation: &str) {
    if let Some(storage) = storage()
        && read(&storage).is_some_and(|d| d.belongs_to(store, conversation))
    {
        let _ = storage.remove_item(KEY);
    }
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
        && storage.set_item(KEY, &value).is_err()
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
