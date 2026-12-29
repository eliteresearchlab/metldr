//! Files belong to the selected project. Only an explicit choice can change the prompt.
use super::*;
use crate::pins::files::project as destination;
use crate::projects::{File, MAX_FILE, archive, blobs};
use js_sys::{Array, Uint8Array};
use std::collections::BTreeSet;
use wasm_bindgen_futures::JsFuture;
use web_sys::Blob;
pub(in super::super) mod preview;

const READ_ERROR: &str = "Could not read that file. Reopen Projects and try again.";
const LARGE: &str = "Each file can be up to 64 MiB.";

pub(super) struct Upload {
    project: String,
    revision: String,
    body: Blob,
}

fn live(catalog: &Catalog) -> Vec<(String, String)> {
    catalog.projects.iter().flat_map(|(id, p)| {
        p.files.values().map(move |file| (id.clone(), file.revision.clone()))
    }).collect()
}

// Stage a fresh immutable body before publishing its reference. A failed catalog write may
// have committed, so only a later successful read can authorize removing the staged body.
pub(super) async fn publish(previous: String, raw: &str, catalog: &Catalog, staged: Option<Upload>, sweep: bool) -> Result<(), String> {
    let next = JsValue::from_str(raw);
    let keep = sweep.then(|| live(catalog));
    let result = gateway::locked(async move {
        if stored().await? != previous { return Ok(false); }
        if let Some(file) = staged {
            blobs::add(&file.project, &file.revision, &file.body).await?;
        }
        store::keep(&[(KEY, next)]).await?;
        if let Some(keep) = keep {
            let _ = blobs::sweep(&keep).await;
        }
        Ok(true)
    }).await;
    match result {
        Ok(true) => Ok(()),
        Ok(false) => Err(CHANGED.into()),
        Err(_) => Err(SAVE_ERROR.into()),
    }
}

pub(super) async fn recover() {
    let _ = gateway::locked(async {
        let (raw, catalog) = load().await.map_err(|_| JsValue::NULL)?;
        if !raw.is_empty() { blobs::sweep(&live(&catalog)).await?; }
        Ok(())
    }).await;
}

#[derive(Default)]
pub(super) struct View {
    editor: Option<Editor>,
    selection: Option<BTreeSet<String>>,
}

#[derive(Default)]
struct Editor {
    original: Option<String>,
    path: TextEdit,
    text: TextEdit,
    formatted: Option<pins::Formatted>,
    // Preserve binary data and long files unchanged. A preview is never saved as the full file.
    source: Option<Blob>,
    pdf: bool,
    image: Option<(String, ::rune::Pixels)>,
    removing: bool,
    dirty: bool,
    discard: Option<fn(&mut State, &mut Tx)>,
}

impl Editor {
    fn can_preview(&self) -> bool {
        self.original.is_some() && !self.dirty && !self.removing && self.discard.is_none()
            && self.text.preedit.is_none() && self.path.preedit.is_none()
    }
}

pub(super) fn confirm_discard(s: &mut State, tx: &mut Tx, action: fn(&mut State, &mut Tx)) -> bool {
    let Some(e) = s.projects.files.as_mut().and_then(|v| v.editor.as_mut()) else { return false };
    if !e.dirty { return false; }
    e.discard = Some(action);
    tx.focus("file-stay");
    true
}

fn discard(s: &mut State, tx: &mut Tx) {
    // A cancelled picker leaves the old editor and its unsaved changes intact.
    if let Some(action) = editor(s).discard.take() { action(s, tx); }
}

pub(super) fn open(state: &mut State, tx: &mut Tx) {
    state.projects.error.clear();
    state.projects.deleting = false;
    state.projects.files = Some(View::default());
    tx.focus("file-new");
}

pub(super) fn back(state: &mut State, tx: &mut Tx) {
    if confirm_discard(state, tx, open) { return; }
    let Some(view) = &state.projects.files else { return };
    if view.editor.is_some() || view.selection.is_some() { return open(state, tx); }
    state.projects.files = None;
    state.projects.error.clear();
    tx.focus("project-files");
}

fn edit(state: &mut State, tx: &mut Tx, name: &str, text: &str) {
    let mut editor = Editor::default();
    editor.path.replace_text(name);
    editor.text.replace_text(text);
    state.projects.error.clear();
    state.projects.files = Some(View { editor: Some(editor), selection: None });
    tx.focus("file-path");
}

fn editor(state: &mut State) -> &mut Editor {
    state.projects.files.as_mut().unwrap().editor.as_mut().unwrap()
}

async fn snapshot(blob: &Blob) -> Result<(Blob, u32), JsValue> {
    let parts = Array::new();
    let crc = store::checksum(blob, MAX_FILE, Some(&parts)).await?;
    Ok((Blob::new_with_blob_sequence(&parts)?, crc))
}

fn save_file(state: &mut State, _: &mut Tx) {
    let p = &mut state.projects;
    let Some(id) = p.selected.clone() else { return };
    let Some(e) = p.files.as_ref().and_then(|v| v.editor.as_ref()) else { return };
    if p.busy || e.path.preedit.is_some() || e.text.preedit.is_some() { return; }
    let path = e.path.text.clone();
    let mut catalog = p.catalog.clone();
    let Some(project) = catalog.projects.get_mut(&id) else { return };
    let size = e.source.as_ref().map_or(e.text.text.len() as u32, |b| b.size() as u32);
    let replacing = e.original.is_some();
    if let Err(error) = project.check_file(&path, size, replacing) {
        p.error = error.into();
        return;
    }
    let Ok(revision) = identity() else { p.error = SAVE_ERROR.into(); return };
    let source = e.source.clone();
    let text = e.text.text.clone();
    p.busy = true;
    p.error.clear();
    spawn_local(async move {
        let data = match source {
            Some(blob) => snapshot(&blob).await,
            None => Blob::new_with_str_sequence(&Array::of1(&JsValue::from_str(&text)))
                .map(|body| (body, crc32fast::hash(text.as_bytes()))),
        };
        update(move |s, _| {
            let Ok((body, crc)) = data else { s.projects.error = READ_ERROR.into(); return };
            if body.size() != size as f64 { s.projects.error = READ_ERROR.into(); return; }
            catalog.projects.get_mut(&id).unwrap().files.insert(path, File { revision: revision.clone(), size, crc });
            commit(s, catalog, After::Files, Some(Upload { project: id, revision, body }));
        });
    });
}

fn remove(state: &mut State, _: &mut Tx) {
    let p = &state.projects;
    let Some(id) = &p.selected else { return };
    let Some(e) = p.files.as_ref().and_then(|v| v.editor.as_ref()) else { return };
    let Some(name) = e.original.as_ref().filter(|_| e.removing && !p.busy) else { return };
    let mut catalog = p.catalog.clone();
    if catalog.projects.get_mut(id).and_then(|project| project.files.remove(name)).is_some() {
        save(state, catalog, After::Files);
    }
}

async fn checked_body(id: &str, file: &File) -> Result<Blob, &'static str> {
    let body = blobs::read(id, &file.revision).await.map_err(|_| READ_ERROR)?;
    if body.size() != file.size as f64 { return Err(READ_ERROR); }
    if store::checksum(&body, MAX_FILE, None).await.map_err(|_| READ_ERROR)? != file.crc { return Err(READ_ERROR); }
    Ok(body)
}

async fn prepare(name: String, body: Blob, original: Option<String>) -> Result<Editor, JsValue> {
    let mut e = Editor { original, ..Default::default() };
    e.path.replace_text(name);
    let limit = metldr_conversation::MAX_QUESTION_BYTES as u32;
    let sample = store::blob_slice(&body, 0, limit).await?.to_vec();
    let kind = pictures::rune_picture_type(&sample);
    e.pdf = kind == "application/pdf";
    if kind.starts_with("image/") {
        if let Ok(data) = crate::flow::project_picture(&body, &kind, false).await {
            let pixels = ::rune::Pixels::new();
            pixels.set(160, 160, Uint8Array::new(&data).to_vec());
            e.image = Some((kind, pixels));
        }
    } else if kind.is_empty() && !sample.contains(&0) {
        let (text, complete) = match std::str::from_utf8(&sample) {
            Ok(text) => (text, body.size() == sample.len() as f64),
            Err(error) if error.error_len().is_none() && body.size() > sample.len() as f64 =>
                (std::str::from_utf8(&sample[..error.valid_up_to()]).unwrap_or_default(), false),
            _ => ("", false),
        };
        e.text.replace_text(text);
        if complete { return Ok(e); }
    }
    e.source = Some(body);
    Ok(e)
}

fn show(state: &mut State, name: &str) {
    let p = &mut state.projects;
    let Some(id) = p.selected.clone() else { return };
    let Some(file) = p.selected().and_then(|p| p.files.get(name)).cloned() else { return };
    let name = name.to_owned();
    p.busy = true;
    p.error.clear();
    spawn_local(async move {
        let result = async {
            let body = checked_body(&id, &file).await?;
            let mut e = prepare(name.clone(), body, Some(name)).await?;
            if e.source.is_none() {
                e.formatted = pins::Formatted::new(&e.path.text, &e.text.text, true);
            }
            Ok::<_, JsValue>(e)
        }.await;
        update(move |s, tx| match result {
            Ok(e) => {
                s.projects.files = Some(View { editor: Some(e), selection: None });
                tx.focus("file-back");
            }
            Err(_) => s.projects.error = READ_ERROR.into(),
        });
    });
}

fn choose() -> Result<(JsValue, JsFuture), JsValue> {
    let input = web_sys::window().and_then(|w| w.document()).ok_or(JsValue::NULL)?.create_element("input")?;
    input.set_attribute("type", "file")?;
    let chosen = js_sys::Promise::new(&mut |resolve, reject| {
        let _ = js_sys::Reflect::set(&input, &"onchange".into(), &resolve);
        let _ = js_sys::Reflect::set(&input, &"oncancel".into(), &reject);
    });
    crate::call(&input, "click", &[])?;
    Ok((input.into(), JsFuture::from(chosen)))
}

fn upload(state: &mut State, tx: &mut Tx) {
    if !confirm_discard(state, tx, pick) { pick(state, tx); }
}

fn pick(state: &mut State, _: &mut Tx) {
    let Ok((input, chosen)) = choose() else { state.projects.error = READ_ERROR.into(); return };
    let original = state.projects.files.as_ref().and_then(|v| v.editor.as_ref()?.original.clone());
    state.projects.busy = true;
    state.projects.error.clear();
    spawn_local(async move {
        if chosen.await.is_err() { return update(|_, _| {}); }
        let result = async {
            let file = crate::get(&crate::get(&input, "files").ok()?, "0").ok()?;
            let name = original.clone().or_else(|| crate::string_property(&file, "name").ok())?;
            let body = file.dyn_into::<Blob>().ok()?;
            if body.size() > MAX_FILE as f64 { return Some(Err(LARGE)); }
            Some(prepare(name, body, original).await.map_err(|_| READ_ERROR))
        }.await.unwrap_or(Err(READ_ERROR));
        update(move |s, tx| match result {
            Ok(mut e) => {
                e.dirty = true;
                tx.focus(if e.original.is_some() { "file-save" } else { "file-path" });
                s.projects.files = Some(View { editor: Some(e), selection: None });
            }
            Err(error) => s.projects.error = error.into(),
        });
    });
}

pub(super) fn export_all(s: &mut State, _: &mut Tx) {
    export(s, None, false);
}

pub(super) fn verify_zip(s: &mut State, _: &mut Tx) {
    export(s, None, true);
}

pub(super) enum Export {
    Ready { name: String, body: Blob, previous: String },
    Verified(String),
}

fn focus_after_export(s: &State, tx: &mut Tx) {
    tx.focus(if s.projects.files.is_none() { "project-delete" } else { "file-back" });
}

pub(super) fn cancel_export(s: &mut State, tx: &mut Tx) {
    s.projects.export = None;
    focus_after_export(s, tx);
}

async fn current_export(previous: &str) -> Result<(), &'static str> {
    let local = store::local().map_err(|_| READ_ERROR)?;
    let keys = Array::of2(&KEY.into(), &store::ACCEPTED.0.into());
    let saved = crate::await_call(&local, "get", &[keys.into()]).await.map_err(|_| READ_ERROR)?;
    if crate::get(&saved, store::ACCEPTED.0).ok().and_then(|v| v.as_f64()) != Some(store::ACCEPTED.1) {
        return Err("Data access changed. Reopen the panel.");
    }
    if crate::string_property(&saved, KEY).as_deref() != Ok(previous) { return Err(CHANGED); }
    Ok(())
}

pub(super) fn choose_destination(s: &mut State, tx: &mut Tx) {
    let p = &mut s.projects;
    let Some(Export::Ready { name, body, previous }) = p.export.take() else { return };
    let picker = match destination::choose(&name) {
        Ok(picker) => picker,
        Err(e) => {
            p.error = e.into();
            return focus_after_export(s, tx);
        }
    };
    p.busy = true;
    spawn_local(async move {
        let saved = destination::save(picker, &body, || current_export(&previous)).await;
        update(move |s, tx| {
            match saved {
                Ok(name) => s.projects.export = name.map(Export::Verified),
                Err(e) => s.projects.error = e.into(),
            }
            focus_after_export(s, tx);
        });
    });
}

fn export(s: &mut State, single: Option<&str>, verify: bool) {
    let p = &mut s.projects;
    if p.busy || matches!(p.export, Some(Export::Ready { .. })) { return; }
    p.export = None;
    let Some(id) = p.selected.clone() else { return };
    let Some(project) = p.selected() else { return };
    let selection = p.files.as_ref().and_then(|view| view.selection.as_ref());
    let files: Vec<_> = project.files.iter()
        .filter(|(name, _)| single.is_none_or(|one| one == *name) && selection.is_none_or(|set| set.contains(*name)))
        .map(|(path, file)| (path.clone(), file.clone())).collect();
    if selection.is_some_and(|set| set.len() != files.len()) || (single.is_some() && files.is_empty()) {
        p.error = CHANGED.into();
        return;
    }
    if files.is_empty() { p.error = "Choose at least one file.".into(); return; }
    let zip = single.is_none();
    let filename = match single {
        Some(path) => path.rsplit('/').next().unwrap_or(path).to_string(),
        None => metldr_conversation::file_name(&project.name, "project", "zip"),
    };
    let previous = p.raw.clone();
    p.busy = true;
    p.error.clear();
    // An export is independent of deletion. Chrome may cancel the download after it starts.
    p.deleting = false;
    spawn_local(async move {
        let result = async {
            let blob = if zip {
                let parts = Array::new();
                let (headers, directory) = archive::headers(files.iter().map(|(path, f)| (path.as_str(), f.size, f.crc)))?;
                for (header, (_, file)) in headers.into_iter().zip(&files) {
                    parts.push(&Uint8Array::from(header.as_slice()));
                    let body = checked_body(&id, file).await?;
                    parts.push(&body);
                }
                parts.push(&Uint8Array::from(directory.as_slice()));
                Blob::new_with_blob_sequence(&parts).map_err(|_| READ_ERROR)?
            } else {
                checked_body(&id, &files[0].1).await?
            };
            if verify {
                current_export(&previous).await?;
                return Ok(Some(Export::Ready { name: filename, body: blob, previous }));
            }
            gateway::locked(async move {
                if stored().await? != previous { return Ok(Err(CHANGED)); }
                activities::download_blob(&filename, &blob)?;
                Ok(Ok(None))
            }).await.map_err(|_| "Chrome could not start the download.")?
        }.await;
        update(move |s, tx| {
            match result {
                Ok(Some(ready)) => {
                    s.projects.export = Some(ready);
                    return tx.focus("export-choose");
                }
                Ok(None) => {}
                Err(e) => s.projects.error = e.into(),
            }
            focus_after_export(s, tx);
        });
    });
}

pub(super) fn member(state: &State) -> bool {
    let p = &state.projects;
    p.selected.is_some() && current(state).and_then(|link| p.catalog.chat(&link)?.project.as_ref()) == p.selected.as_ref()
}

fn share(state: &mut State, tx: &mut Tx) {
    if !member(state) || !idle(state) || state.projects.busy { return; }
    let Some(e) = state.projects.files.as_ref().and_then(|v| v.editor.as_ref()) else { return };
    if e.formatted.as_ref().is_some_and(|format| !format.source) { return; }
    if e.text.preedit.is_some() || e.path.preedit.is_some() { return; }
    if e.dirty {
        state.projects.error = "Save this file before adding it to the prompt.".into();
        tx.focus("file-save");
        return;
    }
    let Some(blob) = e.source.clone() else { return insert(state, e.text.text.clone()) };
    let Some((kind, _)) = &e.image else { return };
    let kind = kind.clone();
    let path = e.path.text.clone();
    edit_prompt(state, async move {
        let result = crate::flow::project_picture(&blob, &kind, true).await;
        move |s: &mut State, tx: &mut Tx| {
            let converted = result.and_then(|v| Ok((crate::string_property(&v, "data")?, crate::string_property(&v, "preview")?)));
            match converted {
                Ok((data, thumb)) => {
                    let name = path.rsplit('/').next().unwrap_or(&path);
                    match pictures::attach(s, name.into(), data, thumb) {
                        Ok(()) => finish(s, tx),
                        Err(reason) => s.projects.error = reason.into(),
                    }
                }
                Err(e) => s.projects.error = e.as_string().unwrap_or_else(|| "Could not attach this picture.".into()),
            }
        }
    });
}

fn collect_rows(s: &mut State, tx: &mut Tx) {
    if !member(s) { return; }
    let Some(text) = s.updates.as_ref().and_then(|u| {
        let saved = u.collection.borrow();
        let c = saved.as_ref()?;
        markdown::export::ledger(&c.columns, &c.rows)
    }) else { s.projects.error = "Could not prepare the collected rows.".into(); return };
    edit(s, tx, "rows.json", &text);
}

impl View {
    pub(super) fn view(&self, s: &State) -> El {
        let (p, t) = (s.preferences.palette(), s.preferences.typography());
        let button = |label: &str, key: &str, action: fn(&mut State, &mut Tx)| {
            if matches!(key, "file-remove" | "file-confirm" | "file-discard") {
                return rows::danger(s, key, label, true, action).self_start();
            }
            let primary = matches!(key, "file-save" | "file-new" | "file-zip" | "file-stay");
            rows::action(s, key, label, primary, true, Cue::Page, action).self_start()
        };
        let mut body = col().w_full().gap(d::GAP);
        let Some(project) = s.projects.selected() else { return body };
        let detail = self.selection.is_some() || self.editor.is_some();
        let back_label = if detail { "Back to files" } else { "Back to project" };
        let saved = self.editor.as_ref().filter(|e| e.discard.is_none()).and_then(|e| e.original.as_ref());
        if saved.is_none() { body = body.child(button(back_label, "file-back", back)); }
        if let Some(e) = &self.editor {
            if e.discard.is_some() {
                return body.child(t.text("Discard unsaved file changes?").role("alert"))
                    .child(button("Keep editing", "file-stay", |s, tx| {
                        editor(s).discard = None;
                        tx.focus("file-save");
                    }))
                    .child(button("Discard changes", "file-discard", discard));
            }
            if let Some(path) = saved {
                let mut header = rows::file_header(s, "file-back", back_label, path, back);
                let enabled = !s.projects.busy && e.can_preview();
                if let Some(format) = &e.formatted {
                    let label = if format.source { "Show preview" } else { "Show source" };
                    header = header.child(rows::action(s, "file-preview", label, false, enabled, Cue::Press, |s, tx| {
                        if s.projects.busy { return; }
                        let e = editor(s);
                        if !e.can_preview() { return; }
                        if let Some(format) = &mut e.formatted {
                            format.source = !format.source;
                            tx.focus("file-preview");
                        }
                    }).ml(0.0).radius(theme::chat::ROW));
                }
                if enabled {
                    let open = conversations::icon_button(&rows::EXTERNAL, d::ICON, d::TARGET, theme::chat::ROW, p)
                        .key("file-preview-tab").label("Open preview in new tab");
                    header = header.child(rows::button(s, open, true, Cue::Press, preview::open));
                }
                body = body.child(header);
                if let Some(format) = &e.formatted && !format.source {
                    return body.child(format.view(s, &e.text.text));
                }
            } else {
                let path = rows::input(s, "file-path", &e.path, d::TARGET, |s| &mut editor(s).path)
                    .on_input_change(|s: &mut State, _| editor(s).dirty = true);
                body = body.child(rows::field(s, "File path", path, d::TARGET, None, None));
            }
            if let Some(blob) = &e.source {
                if let Some((_, pixels)) = &e.image {
                    body = body.child(row().size(160.0, 160.0).pixels(pixels).label("Picture preview"));
                } else if !e.text.text.is_empty() {
                    body = body.child(t.text("Start of file").role("heading"))
                        .child(t.text(&e.text.text).wrap_anywhere());
                }
                body = body.child(t.text(format!("{} bytes", blob.size() as u32)));
            } else {
                let input = rows::input(s, "file-text", &e.text, d::PROMPT, |s| &mut editor(s).text)
                    .on_input_change(|s: &mut State, _| editor(s).dirty = true);
                body = body.child(rows::field(s, "Contents", input, d::PROMPT, None, None));
            }
            if e.removing {
                return body.child(t.text("Delete this saved file?").role("alert"))
                    .child(row().gap(d::GAP)
                        .child(button("Cancel", "file-keep", |s, tx| { editor(s).removing = false; tx.focus("file-remove"); }))
                        .child(button("Delete file", "file-confirm", remove)));
            }
            body = body.child(button("Save file", "file-save", save_file));
            if member(s) && (e.source.is_none() || (e.image.is_some() && s.gateway().is_some())) {
                body = body.child(button("Add to current prompt", "file-insert", share));
            }
            if e.original.is_some() {
                body = body.child(button("Download saved file", "file-download", |s, _| {
                    let name = editor(s).original.clone();
                    if let Some(name) = name { export(s, Some(&name), false); }
                })).child(button("Save and verify copy", "file-verify", |s, _| {
                    let name = editor(s).original.clone();
                    if let Some(name) = name { export(s, Some(&name), true); }
                })).child(button("Replace from device", "file-replace", upload))
                    .child(button("Remove file", "file-remove", |s, tx| { editor(s).removing = true; tx.focus("file-keep"); }));
            }
            return body;
        }
        body = body.child(t.text(&project.name).font(d::group(t)).role("heading").wrap_anywhere());
        if let Some(selected) = &self.selection {
            for (name, file) in &project.files {
                let path = name.clone();
                body = body.child(rows::switch(s, format!("choose-{}", file.revision), name, selected.contains(name), true, move |s, on, _| {
                    if let Some(set) = s.projects.files.as_mut().and_then(|v| v.selection.as_mut()) {
                        if on { set.insert(path.clone()); } else { set.remove(&path); }
                    }
                }));
            }
            return body.child(button("Download selected as ZIP", "file-zip", export_all))
                .child(button("Save and verify selected ZIP", "file-verify-zip", verify_zip));
        }
        body = body.child(row().w_full().items_center().gap(d::INSET).flex_wrap()
            .child(button("New text file", "file-new", |s, tx| edit(s, tx, "", "")))
            .child(button("Add from device", "file-upload", upload)));
        if member(s) {
            if !s.draft.text.is_empty() {
                body = body.child(button("Save current draft as text", "file-draft", |s, tx| edit(s, tx, "progress.txt", &s.draft.text.clone())));
            }
            if s.updates.as_ref().is_some_and(|u| u.collection.borrow().as_ref().is_some_and(|c| !c.rows.is_empty())) {
                body = body.child(button("Save collected rows", "file-rows", collect_rows));
            }
        }
        if !project.files.is_empty() {
            body = body.child(button("Download all as ZIP", "file-all", export_all))
                .child(button("Save and verify ZIP", "file-verify-all", verify_zip));
            if project.files.len() > 1 {
                body = body.child(button("Choose files to download", "file-choose", |s, tx| {
                    if let Some(view) = &mut s.projects.files { view.selection = Some(BTreeSet::new()); }
                    tx.focus("file-back");
                }));
            }
        }
        for (name, file) in &project.files {
            let path = name.clone();
            body = body.child(conversations::chat_row(p, t, name, None, format!("file-{}", file.revision), true, move |s, _| show(s, &path)));
        }
        body
    }
}
