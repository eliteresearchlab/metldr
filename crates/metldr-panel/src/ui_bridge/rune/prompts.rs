//! Prompts the reader saves under a name, then puts in the message by typing `/`. A prompt is only
//! text: choosing one fills the draft and the reader still sends it. An imported file is shown in
//! the form first, and gives metldr no instruction, setting or approval.

use super::*;
use ::rune::{El, TextEdit, col, row};
use metldr_conversation::MAX_QUESTION_BYTES;
use std::collections::BTreeMap;
use wasm_bindgen::closure::Closure;

/// The prompts as one JSON list, in `chrome.storage.local`.
pub(super) const KEY: &str = "metldr.prompts";
/// Typed as `/usage`, it opens the totals, so no prompt can take its name.
pub(super) const USAGE: &str = "usage";
const MOST: usize = 100;
const LONGEST_NAME: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize, serde::Serialize)]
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
                return Err("You have 100 prompts. Delete one first.");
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
        USAGE => Err("/usage opens your totals. Choose another name."),
        name if name.len() > LONGEST_NAME => Err("Use up to 40 characters."),
        name if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) => {
            Err("Use English letters, numbers, hyphens or underscores.")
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
    list: Option<Result<Vec<Prompt>, String>>,
    /// What the last change came to.
    changed: Option<Result<Option<String>, String>>,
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

async fn stored() -> Result<Vec<Prompt>, String> {
    let error = "Couldn’t load your prompts.";
    let raw = store::value(KEY).await.map_err(|_| error)?;
    if raw.is_undefined() { return Ok(Vec::new()); }
    serde_json::from_str(&raw.as_string().ok_or(error)?).map_err(|_| error.into())
}

#[derive(Default)]
pub(super) struct Prompts {
    inbox: Rc<RefCell<Inbox>>,
    pub(super) list: Vec<Prompt>,
    /// A draft belongs to the exact saved prompt it started from, or to New prompt.
    editing: Option<Option<Prompt>>,
    drafts: BTreeMap<Option<Prompt>, Prompt>,
    busy: bool,
    imported: bool,
    load: Option<Result<(), String>>,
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

    pub(super) fn poll(&mut self, tx: &mut Tx, visible: bool) -> bool {
        let Inbox { list, changed, file } = std::mem::take(&mut *self.inbox.borrow_mut());
        let any = list.is_some() || changed.is_some() || file.is_some();
        if let Some(result) = list {
            self.load = Some(result.map(|list| {
                self.drafts.retain(|saved, _| saved.as_ref().is_none_or(|p| list.contains(p)));
                self.list = list;
            }));
        }
        if let Some(result) = changed {
            self.busy = false;
            match result {
                Ok(Some(name)) => {
                    self.editing = None;
                    self.deleted = None;
                    if visible { tx.focus(format!("prompt-edit-{name}")); }
                }
                Ok(None) => if visible { tx.focus("prompt-undo"); },
                Err(why) => {
                    if let Some(p) = &self.deleted && self.get(&p.name).is_some() {
                        self.deleted = None;
                    }
                    if visible && self.editing.is_some() { tx.focus("prompt-name"); }
                    self.error = Some(why);
                }
            }
        }
        match file {
            Some(Ok(prompt)) => {
                self.edit(None, Some(prompt));
                self.imported = true;
                if visible { tx.focus("prompt-name"); }
            }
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

    fn keep(&mut self) {
        let Some(saved) = &self.editing else { return; };
        if saved.is_none() && self.name.text.is_empty() && self.text.text.is_empty() { return; }
        let draft = Prompt { name: self.name.text.clone(), text: self.text.text.clone() };
        if saved.as_ref() != Some(&draft) {
            self.drafts.entry(saved.clone()).or_insert(draft);
        }
    }

    pub(super) fn edit(&mut self, saved: Option<Prompt>, new: Option<Prompt>) {
        self.keep();
        let draft = new.or_else(|| self.drafts.remove(&saved));
        let prompt = draft.as_ref().or(saved.as_ref());
        self.name.replace_text(prompt.map_or("", |p| &p.name));
        self.text.replace_text(prompt.map_or("", |p| &p.text));
        self.editing = Some(saved);
        self.imported = false;
        self.error = None;
        self.deleted = None;
    }

    fn change(&mut self, change: Change, wake: Option<::rune::Waker>) {
        if self.busy { return; }
        self.busy = true;
        self.error = None;
        let inbox = Rc::clone(&self.inbox);
        spawn_local(async move {
            let changed = async {
                let mut list = stored().await?;
                let name = match &change {
                    Change::Put { prompt, .. } => Some(prompt.name.clone()),
                    Change::Remove(_) => None,
                };
                apply(&mut list, change)?;
                let error = "Couldn’t save changes to your prompts. Try again.";
                let raw = serde_json::to_string(&list).map_err(|_| error)?;
                store::keep(&[(KEY, raw.into())]).await.map_err(|_| error)?;
                inbox.borrow_mut().list = Some(Ok(list));
                Ok(name)
            }.await;
            inbox.borrow_mut().changed = Some(changed);
            if let Some(wake) = wake {
                wake();
            }
        });
    }

    fn save(&mut self, wake: Option<::rune::Waker>, tx: &mut Tx) {
        let Some(saved) = &self.editing else { return };
        let was = saved.as_ref().map(|p| p.name.clone());
        let text = self.text.text.trim();
        match slug(&self.name.text) {
            Err(why) => { self.error = Some(why.into()); tx.focus("prompt-name"); }
            Ok(_) if text.is_empty() || text.len() > MAX_QUESTION_BYTES => {
                self.error = Some(if text.is_empty() { "Write the prompt." } else { "Keep the prompt within 16,384 bytes." }.into());
                tx.focus("prompt-text");
            }
            Ok(name) => self.change(Change::Put { was, prompt: Prompt { name, text: text.to_owned() } }, wake),
        }
    }

    fn import(&mut self, wake: Option<::rune::Waker>) {
        self.error = None;
        let inbox = Rc::clone(&self.inbox);
        let opened = pick(move |file| {
            inbox.borrow_mut().file = Some(file);
            if let Some(wake) = &wake { wake(); }
        });
        if opened.is_err() { self.error = Some("Couldn’t open the file picker.".into()); }
    }

    pub(super) fn editor(&self) -> Option<&'static str> {
        self.editing.as_ref().map(|was| if was.is_some() { "Edit prompt" } else { "New prompt" })
    }

    pub(super) fn leave(&mut self, tx: &mut Tx, cancel: bool) {
        if self.busy { return; }
        if !cancel { self.keep(); }
        let Some(was) = self.editing.take() else { return; };
        if let Some(p) = was { tx.focus(format!("prompt-edit-{}", p.name)); }
        else { tx.focus(if self.imported { "prompt-import" } else { "prompt-new" }); }
        self.error = None;
        self.name.clear();
        self.text.clear();
    }

    pub(super) fn index(&self, s: &State, selected: Option<Destination>) -> El {
        let page = Destination::Prompts;
        if matches!(self.load, Some(Err(_))) { return page.row(s, selected, "Unavailable"); }
        let Some(first) = self.list.first() else {
            return page.row(s, selected, if self.load.is_some() { "None" } else { "Loading…" });
        };
        let n = self.list.len();
        let mut value = format!("/{}", first.name);
        if n > 1 { value.push_str(&format!(" +{}", n - 1)); }
        page.row(s, selected, &value).label(format!("Saved prompts, {n} saved, first /{}", first.name))
    }

    pub(super) fn view(&self, s: &State) -> El {
        if self.editing.is_some() { return self.form(s); }
        let add = rows::action(s, "prompt-new", "New prompt", true, !self.busy, Cue::Press, |s, tx| {
            s.page_tools.prompts.edit(None, None);
            tx.focus("prompt-name");
        });
        let import = rows::action(s, "prompt-import", "Import file", false, !self.busy, Cue::Press, |s, _| {
            s.page_tools.prompts.import(s.page_tools.wake());
        });
        let mut out = col().key("prompts").role("region").label("Saved prompts").w_full().gap(d::GROUP)
            .child(rows::actions(import, add));
        if let Some(Err(why)) = &self.load {
            let retry = rows::action(s, "prompt-retry", "Retry", false, true, Cue::Press, |s, tx| {
                s.page_tools.prompts.load = None;
                s.page_tools.prompts.loader().load(s.page_tools.wake());
                tx.focus("prompt-new");
            });
            return out.child(rows::actions(rows::status(s, why, true).shrink(), retry));
        }
        if let Some(gone) = &self.deleted && self.get(&gone.name).is_none() {
            let undo = rows::action(s, "prompt-undo", "Undo", false, !self.busy, Cue::Press, |s, _| {
                let wake = s.page_tools.wake();
                let prompts = &mut s.page_tools.prompts;
                if let Some(prompt) = prompts.deleted.clone() { prompts.change(Change::Put { was: None, prompt }, wake); }
            });
            out = out.child(rows::actions(rows::status(s, format!("Deleted /{}.", gone.name), false).shrink(), undo));
        }
        out = out.children(self.error.as_ref().map(|e| rows::status(s, e, true)));
        if self.list.is_empty() && self.error.is_none() {
            return out.child(rows::hint(s, if self.load.is_some() { "Type / in chat to use a saved prompt." } else { "Loading…" }));
        }
        let t = s.preferences.typography();
        out.child(rows::list(s, self.list.iter().map(|prompt| {
            let name = prompt.name.clone();
            let words = rows::highlight(col()).key(format!("prompt-edit-{name}")).label(format!("Edit /{name}"))
                .min_w(0.0).min_h(d::LIST_ROW).justify_center()
                .child(t.text(format!("/{name}")).font(d::code(t)).color(s.preferences.palette().ink_2).truncate())
                .child(t.text(prompt.opening()).font(d::hint(t)).color(s.preferences.palette().ink_2).truncate());
            let edit = rows::button(s, words, !self.busy, Cue::Press, move |s, tx| {
                let prompts = &mut s.page_tools.prompts;
                if let Some(p) = prompts.get(&name).cloned() {
                    prompts.edit(Some(p), None);
                    tx.focus("prompt-name");
                }
            });
            let name = prompt.name.clone();
            let delete = rows::danger(s, format!("prompt-delete-{name}"), "Delete", !self.busy, move |s, _| {
                let wake = s.page_tools.wake();
                let prompts = &mut s.page_tools.prompts;
                prompts.deleted = prompts.get(&name).cloned();
                prompts.change(Change::Remove(name.clone()), wake);
            }).label(format!("Delete /{}", prompt.name));
            rows::entry(edit, delete)
        })))
    }

    fn form(&self, s: &State) -> El {
        let t = s.preferences.typography();
        let title = row().w_full().items_center().gap(d::GAP).child(t.legend("Name").font(d::action(t)))
            .children(slug(&self.name.text).ok().map(|name| t.text(format!("/{name}")).font(d::code(t))
                .color(s.preferences.palette().ink_2).align(::rune::Align::End).grow(1.0).truncate()));
        let input = |key: &'static str, edit: &TextEdit, height, get: fn(&mut State) -> &mut TextEdit| {
            rows::input(s, key, edit, height, get).disabled(self.busy)
                .on_input_change(|s: &mut State, _| s.page_tools.prompts.error = None)
        };
        let error = self.error.as_deref();
        let len = self.text.text.trim().len();
        let body = !(1..=MAX_QUESTION_BYTES).contains(&len) && slug(&self.name.text).is_ok();
        let name = rows::field(s, "Name", input("prompt-name", &self.name, d::TARGET, |s| &mut s.page_tools.prompts.name),
            d::TARGET, Some(title), error.filter(|_| !body));
        let text = rows::field(s, "Prompt", input("prompt-text", &self.text, d::PROMPT, |s| &mut s.page_tools.prompts.text),
            d::PROMPT, None, error.filter(|_| body));
        let save = rows::pending(rows::action(s, "prompt-save", if self.busy { "Saving…" } else { "Save" }, true, !self.busy,
            Cue::Press, |s, tx| s.page_tools.prompts.save(s.page_tools.wake(), tx)).label("Save prompt"), self.busy);
        let cancel = rows::action(s, "prompt-cancel", "Cancel", false, !self.busy, Cue::Press, |s, tx| s.page_tools.prompts.leave(tx, true));
        col().w_full().gap(d::GROUP).child(col().w_full().gap(d::FIELD_GAP).child(name).child(text)).child(rows::actions(cancel, save))
    }
}

fn pick(done: impl Fn(Result<Prompt, String>) + 'static) -> Result<(), JsValue> {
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
                if size > 2.0 * MAX_QUESTION_BYTES as f64 { return Ok(None); }
                let text = crate::await_call(&file, "text", &[]).await?.as_string().ok_or(JsValue::UNDEFINED)?;
                Ok::<_, JsValue>(Some(from_file(&name, &text)))
            };
            done(match read.await {
                Ok(Some(prompt)) => Ok(prompt),
                Ok(None) => Err("That file is too large.".into()),
                Err(_) => Err("Couldn’t read the file.".into()),
            });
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

        let mut tx = Tx::default();
        let mut s = State::default();
        let saved = list.pop().unwrap();
        s.page_tools.prompts.edit(Some(saved.clone()), None);
        s.page_tools.prompts.text.replace_text("unfinished");
        s.close_settings(&mut tx);
        s.draft.replace_text("from chat");
        s.open_prompts(true, &mut tx);
        let p = &mut s.page_tools.prompts;
        assert_eq!(p.text.text, "from chat");
        p.leave(&mut tx, true);
        p.edit(Some(saved.clone()), None);
        assert_eq!(p.text.text, "unfinished");
        p.leave(&mut tx, false);
        p.edit(Some(prompt("brief", "changed")), None);
        assert_eq!(p.text.text, "changed");
        p.leave(&mut tx, false);
        p.inbox.borrow_mut().list = Some(Ok(Vec::new()));
        p.poll(&mut tx, true);
        p.edit(Some(saved), None);
        assert_eq!(p.text.text, "new");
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
