//! The reader's standing notes: what the model should know or do in every answer. The service
//! worker and the chat read them from `chrome.storage.local` (`metldr_core::page::NOTES`).

use super::*;
use ::rune::{El, TextEdit, col};
use metldr_core::page::{MAX_NOTES, NOTES};

#[derive(Default, Clone, Copy, PartialEq)]
enum Saved {
    #[default]
    Idle,
    Saving,
    Done,
    Failed,
}

/// What arrived since the last frame: the notes as stored, or why not, and a save's result.
#[derive(Default)]
struct Inbox {
    stored: Option<Result<String, ()>>,
    saved: Option<bool>,
}

#[derive(Default)]
pub(super) struct Notes {
    inbox: Rc<RefCell<Inbox>>,
    /// The notes as stored, once read.
    stored: Option<String>,
    unread: bool,
    edit: TextEdit,
    saved: Saved,
}

/// Reads the stored notes into a form's inbox.
pub(super) struct Loader(Rc<RefCell<Inbox>>);

impl Loader {
    pub(super) fn load(&self, wake: Option<::rune::Waker>) {
        let inbox = Rc::clone(&self.0);
        spawn_local(async move {
            let read = store::value(NOTES).await;
            inbox.borrow_mut().stored = Some(read.map(|v| v.as_string().unwrap_or_default()).map_err(|_| ()));
            if let Some(wake) = &wake {
                wake();
            }
        });
    }
}

impl Notes {
    /// A handle that reads the stored notes into this form, for a listener to keep.
    pub(super) fn loader(&self) -> Loader {
        Loader(Rc::clone(&self.inbox))
    }

    /// Takes what arrived since the last frame; true when anything did. Text the reader is still
    /// writing stays.
    pub(super) fn poll(&mut self) -> bool {
        let Inbox { stored, saved } = std::mem::take(&mut *self.inbox.borrow_mut());
        if let Some(saved) = saved {
            self.saved = if saved { Saved::Done } else { Saved::Failed };
        }
        let changed = stored.is_some() || saved.is_some();
        match stored {
            Some(Ok(text)) => {
                if self.stored.as_ref().is_none_or(|old| *old == self.edit.text) && self.edit.text != text {
                    self.edit.replace_text(&text);
                }
                self.stored = Some(text);
                self.unread = false;
            }
            Some(Err(())) => self.unread = true,
            None => {}
        }
        changed
    }

    pub(super) fn value(&self) -> &'static str {
        match &self.stored {
            Some(text) if text.is_empty() => "None",
            Some(_) => "On",
            None if self.unread => "Unavailable",
            None => "Loading…",
        }
    }

    fn save(&mut self, wake: Option<::rune::Waker>) {
        if self.saved == Saved::Saving {
            return;
        }
        self.saved = Saved::Saving;
        let text = self.edit.text.trim().to_owned();
        self.edit.replace_text(&text);
        let inbox = Rc::clone(&self.inbox);
        spawn_local(async move {
            let kept = store::keep(&[(NOTES, text.as_str().into())]).await.is_ok();
            let mut inbox = inbox.borrow_mut();
            inbox.saved = Some(kept);
            if kept {
                inbox.stored = Some(Ok(text));
            }
            drop(inbox);
            if let Some(wake) = &wake {
                wake();
            }
        });
    }

    pub(super) fn view(&self, s: &State) -> El {
        if self.unread {
            return col().w_full().gap(d::HINT).child(rows::status(s, "Couldn’t load your notes.", true))
                .child(rows::action(s, "notes-retry", "Retry", false, true, Cue::Press, |s, _| {
                    s.page_tools.notes.loader().load(s.page_tools.wake());
                }).self_start());
        }
        let Some(stored) = &self.stored else { return rows::status(s, "Loading…", false) };
        let hint = match s.session {
            Session::Ready(_) => "Added to page and email summaries and to email replies. Agents and companion chats do not see them.",
            _ => "Added to answers, page and email summaries, and email replies.",
        };
        let caption = rows::hint(s, hint);
        let long = self.edit.text.trim().len() > MAX_NOTES;
        let error = long.then(|| format!("These notes are {} bytes too long. The limit is {MAX_NOTES} bytes.", self.edit.text.trim().len() - MAX_NOTES));
        let busy = self.saved == Saved::Saving;
        let input = rows::input(s, "notes-text", &self.edit, d::SITES, |s| &mut s.page_tools.notes.edit)
            .disabled(busy).description(hint)
            .on_input_change(|s: &mut State, _| s.page_tools.notes.saved = Saved::Idle);
        let field = rows::field(s, "Your notes", input, d::SITES, Some(caption), error.as_deref());
        let ready = !busy && !long && self.edit.text.trim() != stored;
        let save = rows::pending(rows::action(s, "notes-save", if busy { "Saving…" } else { "Save" }, true, ready, Cue::Pulse,
            |s, _| s.page_tools.notes.save(s.page_tools.wake())).label("Save notes"), busy);
        let mut out = col().key("notes-settings").w_full().gap(d::GAP).child(field).child(save.self_end());
        match self.saved {
            Saved::Done => out = out.child(rows::status(s, "Notes saved. Earlier summaries and replies stay as they are.", false)),
            Saved::Failed => out = out.child(rows::status(s, "Couldn’t save your notes. Try again.", true)),
            _ => {}
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_notes_never_replace_text_still_being_written() {
        let mut notes = Notes::default();
        let arrive = |notes: &mut Notes, text: &str| {
            notes.inbox.borrow_mut().stored = Some(Ok(text.into()));
            assert!(notes.poll());
        };
        arrive(&mut notes, "Use metric units.");
        assert_eq!((notes.edit.text.as_str(), notes.value()), ("Use metric units.", "On"));
        arrive(&mut notes, "");
        assert_eq!((notes.edit.text.as_str(), notes.value()), ("", "None"));
        notes.edit.replace_text("Answer in Bangla.");
        arrive(&mut notes, "Written in another window.");
        assert_eq!(notes.edit.text, "Answer in Bangla.");
    }
}
