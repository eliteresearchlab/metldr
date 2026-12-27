//! Prompts the reader saves under a name, then puts in the message by typing `/`. A prompt is only
//! text: choosing one fills the draft and the reader still sends it. An imported file is shown in
//! the form first, and gives metldr no instruction, setting or approval.

use super::preferences::{Palette, Typography};
use super::theme::ThemeCaret;
use super::*;
use ::rune::{El, TextEdit, col, row};
use metldr_conversation::MAX_QUESTION_BYTES;
use wasm_bindgen::closure::Closure;

/// The prompts as one JSON list, in `chrome.storage.local`.
pub(super) const KEY: &str = "metldr.prompts";
/// Typed as `/usage`, it opens the totals, so no prompt can take its name.
pub(super) const USAGE: &str = "usage";
const MOST: usize = 100;
const LONGEST_NAME: usize = 40;

#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
pub(super) struct Prompt {
    pub(super) name: String,
    pub(super) text: String,
}

impl Prompt {
    /// The first words, for a list row.
    pub(super) fn opening(&self) -> &str {
        let line = self.text.trim_start().lines().next().unwrap_or_default();
        line.char_indices().nth(120).map_or(line, |(end, _)| &line[..end])
    }
}

/// One change to the stored list, made to the list as stored at that moment.
#[derive(Clone)]
enum Change {
    /// Saves a prompt, in place of the one named `was`.
    Put { was: Option<String>, prompt: Prompt },
    Remove(String),
}

fn apply(list: &mut Vec<Prompt>, change: Change) -> Result<(), &'static str> {
    match change {
        Change::Remove(name) => list.retain(|prompt| prompt.name != name),
        Change::Put { was, prompt } => {
            if was.as_deref() != Some(&prompt.name) && list.iter().any(|kept| kept.name == prompt.name) {
                return Err("You already have a prompt with this name.");
            }
            list.retain(|kept| Some(&kept.name) != was.as_ref());
            if list.len() == MOST {
                return Err("You have 100 saved prompts. Delete one first.");
            }
            let at = list.partition_point(|kept| kept.name < prompt.name);
            list.insert(at, prompt);
        }
    }
    Ok(())
}

/// A typed name as it is used after `/`: lowercase words joined by hyphens.
fn slug(name: &str) -> Result<String, &'static str> {
    let name = name.trim().trim_start_matches('/');
    let name = name.split_whitespace().collect::<Vec<_>>().join("-").to_ascii_lowercase();
    match name.as_str() {
        "" => Err("Enter a name."),
        USAGE => Err("/usage already opens your totals. Choose another name."),
        name if name.len() > LONGEST_NAME => Err("Use at most 40 characters for the name."),
        name if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) => {
            Err("Use letters, numbers and hyphens for the name.")
        }
        _ => Ok(name),
    }
}

/// A `SKILL.md` or plain text file as a prompt to look at: the name its front matter gives, else
/// the file's, and the text after it.
fn from_file(file: &str, text: &str) -> Prompt {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let parts = text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---"));
    let (front, body) = parts.unwrap_or(("", &text));
    let named = front.lines().find_map(|line| line.strip_prefix("name:"));
    let named = named.map(|name| name.trim().trim_matches(['"', '\'']));
    let name = named.unwrap_or_else(|| file.rsplit_once('.').map_or(file, |(stem, _)| stem));
    Prompt { name: slug(name).unwrap_or_default(), text: body.trim().to_owned() }
}

#[derive(Default)]
struct Inbox {
    list: Option<Vec<Prompt>>,
    /// What the last change came to.
    changed: Option<Result<(), String>>,
    file: Option<Result<Prompt, String>>,
}

/// Reads the stored prompts into the inbox.
pub(super) struct Loader(Rc<RefCell<Inbox>>);

impl Loader {
    pub(super) fn load(&self, wake: Option<::rune::Waker>) {
        let inbox = Rc::clone(&self.0);
        spawn_local(async move {
            let list = stored().await;
            inbox.borrow_mut().list = Some(list);
            if let Some(wake) = wake {
                wake();
            }
        });
    }
}

async fn stored() -> Vec<Prompt> {
    let raw = store::text(KEY).await.unwrap_or_default();
    serde_json::from_str(&raw).unwrap_or_default()
}

#[derive(Default)]
pub(super) struct Prompts {
    inbox: Rc<RefCell<Inbox>>,
    pub(super) list: Vec<Prompt>,
    /// The form is open, for the prompt of this name or a new one.
    editing: Option<Option<String>>,
    name: TextEdit,
    text: TextEdit,
    error: Option<String>,
    /// The last prompt deleted here, for Undo.
    deleted: Option<Prompt>,
    /// The highlighted row of the `/` list, once the arrows moved it.
    pub(super) at: Option<usize>,
}

impl Prompts {
    pub(super) fn loader(&self) -> Loader {
        Loader(Rc::clone(&self.inbox))
    }

    pub(super) fn poll(&mut self) -> bool {
        let Inbox { list, changed, file } = std::mem::take(&mut *self.inbox.borrow_mut());
        let any = list.is_some() || changed.is_some() || file.is_some();
        self.list = list.unwrap_or_else(|| std::mem::take(&mut self.list));
        match changed {
            Some(Ok(())) => self.editing = None,
            Some(Err(why)) => self.error = Some(why),
            None => {}
        }
        match file {
            Some(Ok(prompt)) => self.edit(None, &prompt.name, &prompt.text),
            Some(Err(why)) => self.error = Some(why),
            None => {}
        }
        any
    }

    /// The names a typed `/query` finds, those that start with it first, `usage` among them.
    pub(super) fn found(&self, query: &str) -> Vec<&str> {
        let query = query.to_ascii_lowercase();
        let names = self.list.iter().map(|prompt| prompt.name.as_str()).chain([USAGE]);
        let mut found: Vec<&str> = names.filter(|name| name.contains(&query)).collect();
        found.sort_by_key(|name| !name.starts_with(&query));
        found
    }

    pub(super) fn get(&self, name: &str) -> Option<&Prompt> {
        self.list.iter().find(|prompt| prompt.name == name)
    }

    /// Opens the form with `name` and `text`, for the prompt `was` or a new one.
    pub(super) fn edit(&mut self, was: Option<String>, name: &str, text: &str) {
        self.name.replace_text(name);
        self.text.replace_text(text);
        self.editing = Some(was);
        self.error = None;
        self.deleted = None;
    }

    fn change(&mut self, change: Change, wake: Option<::rune::Waker>) {
        self.error = None;
        let inbox = Rc::clone(&self.inbox);
        spawn_local(async move {
            let mut list = stored().await;
            let changed = match apply(&mut list, change) {
                Ok(()) => {
                    let raw = serde_json::to_string(&list).unwrap_or_default();
                    let kept = store::keep(&[(KEY, raw.into())]).await;
                    kept.map_err(|_| "The prompt could not be saved.".to_owned())
                }
                Err(why) => Err(why.to_owned()),
            };
            let mut inbox = inbox.borrow_mut();
            if changed.is_ok() {
                inbox.list = Some(list);
            }
            inbox.changed = Some(changed);
            drop(inbox);
            if let Some(wake) = wake {
                wake();
            }
        });
    }

    fn save(&mut self, wake: Option<::rune::Waker>) {
        let Some(was) = self.editing.clone() else { return };
        let text = self.text.text.trim();
        let name = match slug(&self.name.text) {
            _ if text.is_empty() => Err("Write the prompt."),
            _ if text.len() > MAX_QUESTION_BYTES => Err("This prompt is longer than a message can be."),
            name => name,
        };
        match name {
            Ok(name) => {
                let prompt = Prompt { name, text: text.to_owned() };
                self.change(Change::Put { was, prompt }, wake);
            }
            Err(why) => self.error = Some(why.into()),
        }
    }

    /// Asks for a text file and opens the form with what it holds.
    fn import(&mut self, wake: Option<::rune::Waker>) {
        self.error = None;
        let inbox = Rc::clone(&self.inbox);
        let opened = pick(move |name, text| {
            let long = "That file is longer than a message can be.".to_owned();
            inbox.borrow_mut().file = Some(text.map(|text| from_file(&name, &text)).ok_or(long));
            if let Some(wake) = &wake {
                wake();
            }
        });
        if opened.is_err() {
            self.error = Some("The file picker could not open.".into());
        }
    }

    pub(super) fn view(&self, typography: Typography, palette: &Palette) -> El {
        let mut out = col().key("prompts").w_full().gap(8.0);
        if self.editing.is_some() {
            out = out.child(self.form(typography, palette));
        } else {
            if self.list.is_empty() {
                out = out.child(typography.text("Save a prompt once, then type / to use it.").wrap().color(palette.ink_2));
            }
            out = out.children(self.list.iter().map(|prompt| line(typography, palette, prompt)));
            let add = key(typography, "New prompt", "New prompt", "prompt-new", |state, tx| {
                state.page_tools.prompts.edit(None, "", "");
                tx.focus("prompt-name");
            });
            let import = key(typography, "Import a file", "Import a file", "prompt-import", |state, _| {
                let wake = state.page_tools.wake();
                state.page_tools.prompts.import(wake);
            });
            out = out.child(row().gap(8.0).flex_wrap().child(add).child(import));
        }
        if let Some(gone) = &self.deleted {
            let undo = key(typography, "Undo", "Undo", "prompt-undo", |state, tx| {
                let wake = state.page_tools.wake();
                let prompts = &mut state.page_tools.prompts;
                if let Some(prompt) = prompts.deleted.take() {
                    prompts.change(Change::Put { was: None, prompt }, wake);
                }
                tx.focus("prompt-new");
            });
            let said = typography.text(format!("Deleted /{}.", gone.name)).role("status").grow(1.0);
            out = out.child(row().w_full().gap(8.0).items_center().child(said).child(undo));
        }
        out.children(self.error.as_ref().map(|why| typography.text(why.as_str()).wrap().key("prompt-error").role("alert")))
    }

    fn form(&self, typography: Typography, palette: &Palette) -> El {
        let field = |key: &'static str, label: &'static str, edit: &TextEdit, tall: bool, edit_of: fn(&mut State) -> &mut TextEdit| {
            let input = ::rune::el::text_input(edit, typography.input())
                .key(key)
                .label(label)
                .w_full()
                .min_h(44.0)
                .padding(10.0)
                .color(palette.ink)
                .caret(palette.ink, palette.selection)
                .theme_caret(palette)
                .on_edit(edit_of)
                .on_input_change(|state: &mut State, _| state.page_tools.prompts.error = None);
            // A long prompt scrolls in a box of its own height, so Save stays near.
            let input = if tall {
                let scroll = ::rune::ScrollSpec { stick_bottom: false };
                col().w_full().h(180.0).scroll(scroll).fill(palette.field).border(1.0, palette.line).child(input)
            } else {
                input.single_line().fill(palette.field).border(1.0, palette.line)
            };
            metldr_ui::field::field(typography.text(label), input, label, Default::default(), |line| typography.text(line.to_owned()))
        };
        let name = field("prompt-name", "Name", &self.name, false, |state| &mut state.page_tools.prompts.name);
        let text = field("prompt-text", "Prompt to save", &self.text, true, |state| &mut state.page_tools.prompts.text);
        let save = key(typography, "Save", "Save prompt", "prompt-save", |state, _| {
            let wake = state.page_tools.wake();
            state.page_tools.prompts.save(wake);
        });
        let cancel = key(typography, "Cancel", "Cancel prompt", "prompt-cancel", |state, tx| {
            state.page_tools.prompts.editing = None;
            state.page_tools.prompts.error = None;
            tx.focus("prompt-new");
        });
        col().w_full().gap(8.0).child(name).child(text).child(row().gap(8.0).child(save).child(cancel))
    }
}

/// One saved prompt: its name, how it starts, Edit and Delete.
fn line(typography: Typography, palette: &Palette, prompt: &Prompt) -> El {
    let name = prompt.name.clone();
    let edit = key(typography, "Edit", format!("Edit {name}"), format!("prompt-edit-{name}"), {
        let name = name.clone();
        move |state, tx| {
            let prompts = &mut state.page_tools.prompts;
            if let Some(Prompt { text, .. }) = prompts.get(&name).cloned() {
                prompts.edit(Some(name.clone()), &name, &text);
                tx.focus("prompt-name");
            }
        }
    });
    let delete = key(typography, "Delete", format!("Delete {name}"), format!("prompt-delete-{name}"), move |state, tx| {
        let wake = state.page_tools.wake();
        let prompts = &mut state.page_tools.prompts;
        prompts.deleted = prompts.get(&name).cloned();
        prompts.change(Change::Remove(name.clone()), wake);
        tx.focus("prompt-undo");
    });
    let words = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(typography.text(format!("/{}", prompt.name)).truncate())
        .child(typography.text(prompt.opening().to_owned()).color(palette.ink_2).truncate());
    row().w_full().gap(8.0).items_center().child(words).child(edit).child(delete)
}

fn key(
    typography: Typography,
    text: &str,
    label: impl Into<String>,
    key: impl Into<String>,
    action: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let el = super::preferences::outlined(typography, text, key).border(1.0, typography.line).label(label).min_h(44.0);
    let press = move |state: &mut State, tx: &mut Tx| {
        state.sound(crate::interaction_audio::Cue::Press);
        action(state, tx);
    };
    metldr_ui::button::button(el, Default::default(), press).press(typography.press)
}

/// Opens Chrome's file picker for one text file; `done` gets its name and text, or no text when it
/// is longer than a message.
fn pick(done: impl Fn(String, Option<String>) + 'static) -> Result<(), JsValue> {
    let document = crate::get(&js_sys::global(), "document")?;
    let input = crate::call(&document, "createElement", &["input".into()])?;
    for (name, value) in [("type", "file"), ("accept", ".md,.txt,text/markdown,text/plain")] {
        js_sys::Reflect::set(&input, &name.into(), &value.into())?;
    }
    let from = input.clone();
    let chosen = Closure::once_into_js(move || {
        spawn_local(async move {
            let read = async {
                let file = crate::get(&crate::get(&from, "files")?, "0")?;
                let name = crate::string_property(&file, "name")?;
                let size = crate::get(&file, "size")?.as_f64().unwrap_or(f64::MAX);
                let text = if size > 2.0 * MAX_QUESTION_BYTES as f64 {
                    None
                } else {
                    crate::await_call(&file, "text", &[]).await?.as_string()
                };
                Ok::<_, JsValue>((name, text))
            };
            if let Ok((name, text)) = read.await {
                done(name, text);
            }
        });
    });
    js_sys::Reflect::set(&input, &"onchange".into(), &chosen)?;
    crate::call(&input, "click", &[]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(name: &str, text: &str) -> Prompt {
        Prompt { name: name.into(), text: text.into() }
    }

    #[test]
    fn a_change_never_loses_another_prompt() {
        let mut list = vec![prompt("brief", "a"), prompt("tidy", "b")];
        let put = |was: Option<&str>, name: &str| Change::Put { was: was.map(Into::into), prompt: prompt(name, "new") };
        assert!(apply(&mut list, put(None, "tidy")).is_err());
        assert!(apply(&mut list, put(Some("brief"), "tidy")).is_err());
        assert_eq!(list, [prompt("brief", "a"), prompt("tidy", "b")]);
        apply(&mut list, put(Some("tidy"), "alpha")).unwrap();
        assert_eq!(list, [prompt("alpha", "new"), prompt("brief", "a")]);
        apply(&mut list, put(Some("brief"), "brief")).unwrap();
        apply(&mut list, Change::Remove("alpha".into())).unwrap();
        assert_eq!(list, [prompt("brief", "new")]);
    }

    #[test]
    fn names_are_what_can_follow_a_slash() {
        assert_eq!(slug(" /Weekly Report ").unwrap(), "weekly-report");
        for name in ["", "/", "usage", "a:b", "خبر", &"a".repeat(41)] {
            assert!(slug(name).is_err(), "{name}");
        }
    }

    #[test]
    fn a_skill_file_becomes_text_to_review() {
        let skill = "\u{feff}---\r\nname: \"Release notes\"\r\ndescription: x\r\n---\r\n\r\nList each change.\r\n";
        assert_eq!(from_file("SKILL.md", skill), prompt("release-notes", "List each change."));
        assert_eq!(from_file("my notes.txt", "Just text"), prompt("my-notes", "Just text"));
        assert_eq!(from_file("x.md", "---\nnot closed"), prompt("x", "---\nnot closed"));
    }

    #[test]
    fn typing_finds_a_name_by_its_start_first() {
        let prompts = Prompts { list: vec![prompt("a-brief", ""), prompt("brief", "")], ..Default::default() };
        assert_eq!(prompts.found(""), ["a-brief", "brief", "usage"]);
        assert_eq!(prompts.found("BR"), ["brief", "a-brief"]);
        assert!(prompts.found("home").is_empty());
    }
}
