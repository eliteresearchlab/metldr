//! Read-only view of one saved revision. The tab never opens the project editor.
use super::*;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    project: String,
    path: String,
    file: File,
}

impl Saved {
    fn matches(&self, catalog: &Catalog) -> bool {
        catalog.projects.get(&self.project).and_then(|p| p.files.get(&self.path)) == Some(&self.file)
    }

    async fn current(&self) -> bool {
        store::accepted().await && load().await.is_ok_and(|(_, catalog)| self.matches(&catalog))
    }

    async fn read(self) -> Option<Content> {
        if !self.current().await { return None; }
        let body = export_body(&self.project, &self.file).await.ok()?;
        let mut e = prepare(self.path.clone(), body, None).await.ok()?;
        let text = std::mem::take(&mut e.text.text);
        let partial = e.source.is_some();
        let image = e.image.take().map(|(_, pixels)| pixels);
        drop(e);
        let formatted = if partial { None } else { pins::Formatted::new(&self.path, &text, false) };
        // Never hold the writer lock while checksumming or decoding an image.
        let saved = gateway::locked(async move {
            Ok(self.current().await.then_some(self))
        }).await.ok()??;
        Some(Content { saved, text, formatted, image, partial })
    }
}

pub(super) fn open(s: &mut State, _: &mut Tx) {
    let p = &mut s.projects;
    if p.busy || !p.open { return; }
    let Some(e) = p.files.as_ref().and_then(|v| v.editor.as_ref()).filter(|e| e.can_preview()) else { return };
    let (Some(project), Some(path)) = (&p.selected, &e.original) else { return };
    let Some(file) = p.selected().and_then(|project| project.files.get(path)) else {
        p.error = CHANGED.into();
        return;
    };
    let saved = Saved { project: project.clone(), path: path.clone(), file: file.clone() };
    p.error.clear();
    if !serde_json::to_string(&saved).is_ok_and(|descriptor| open_saved_preview(descriptor).is_ok()) {
        p.error = "Could not open the preview tab.".into();
    }
}

#[derive(Default)]
pub(in super::super) enum Tab {
    #[default]
    Idle,
    Loading(Rc<Cell<Option<Tab>>>),
    Ready(Box<Content>),
    Expired,
}

pub(in super::super) struct Content {
    saved: Saved,
    text: String,
    formatted: Option<pins::Formatted>,
    image: Option<::rune::Pixels>,
    partial: bool,
}

pub fn setup(s: &mut State, wake: ::rune::Waker) {
    let descriptor = take_saved_preview();
    if !matches!(s.projects.preview, Tab::Idle) { return; }
    s.preferences.setup(wake.clone());
    let Some(saved) = descriptor.and_then(|value| serde_json::from_str::<Saved>(&value).ok()) else {
        s.projects.preview = Tab::Expired;
        return;
    };
    let slot = Rc::new(Cell::new(None));
    let target = Rc::downgrade(&slot);
    s.projects.preview = Tab::Loading(slot);
    spawn_local(async move {
        // Invalidating the tab drops the only owner. Stop before the next chunk
        // and never deliver a late result, even if the file is restored.
        let mut read = std::pin::pin!(saved.read());
        let result = std::future::poll_fn(|cx| {
            if target.strong_count() == 0 { return Poll::Ready(None); }
            read.as_mut().poll(cx)
        }).await;
        if let Some(slot) = target.upgrade() {
            slot.set(Some(match result {
                Some(content) => Tab::Ready(Box::new(content)),
                None => Tab::Expired,
            }));
            wake();
        }
    });
}

pub fn invalidate(s: &mut State, tx: &mut Tx, catalog: Option<String>) {
    if let Tab::Ready(content) = &s.projects.preview
        && let Some(raw) = catalog
        && let Ok(current) = serde_json::from_str::<Catalog>(&raw)
        && current.validate().is_ok() && content.saved.matches(&current) {
        return;
    }
    s.projects.preview = Tab::Expired;
    // Revoked content must not remain in a fading layer.
    tx.settle();
}

pub fn poll(s: &mut State, _: f64, _: &mut Tx) -> bool {
    let changed = s.preferences.poll();
    if let Tab::Loading(slot) = &s.projects.preview && let Some(next) = slot.take() {
        s.projects.preview = next;
        return true;
    }
    changed
}

pub fn view(s: &State, _: &mut Cx<State>) -> El {
    let t = s.preferences.typography();
    let body = match &s.projects.preview {
        Tab::Idle | Tab::Loading(_) => t.text("Opening preview…").role("status"),
        Tab::Expired => t.text("Preview unavailable. Reopen the file in Projects.").wrap().role("alert"),
        Tab::Ready(content) => content.view(s),
    };
    let scroll = col().w_full().items_center().padding(d::INSET).child(body.w_full().max_w(COLUMN))
        .grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false });
    card(s, Vec::new(), scroll)
}

impl Content {
    fn view(&self, s: &State) -> El {
        let t = s.preferences.typography();
        let size = self.saved.file.size;
        let title = col().gap(d::HINT).grow(1.0).shrink().min_w(0.0)
            .child(t.text(&self.saved.path).font(d::title(t)).wrap_anywhere().role("heading").level(1))
            .child(rows::hint(s, format!("{size} bytes")));
        let mut header = row().w_full().gap(d::GAP).items_center().child(title);
        if let Some(format) = &self.formatted {
            let label = if format.source { "Show preview" } else { "Show source" };
            let toggle = rows::action(s, "preview-source", label, false, true, Cue::Press, |s, tx| {
                let Tab::Ready(content) = &mut s.projects.preview else { return };
                if let Some(format) = &mut content.formatted {
                    format.source = !format.source;
                    tx.focus("preview-source");
                }
            }).ml(0.0).radius(theme::chat::ROW).self_start();
            header = header.child(toggle);
        }
        let mut body = col().gap(d::INSET).child(header);
        if let Some(format) = &self.formatted { return body.child(format.view(s, &self.text)); }
        if let Some(pixels) = &self.image {
            return body.child(row().size(160.0, 160.0).pixels(pixels).label("Picture preview"));
        }
        if self.text.is_empty() {
            return body.child(rows::hint(s, if size == 0 { "Empty file" } else { "No preview available." }));
        }
        if self.partial { body = body.child(t.text("Start of file").font(d::group(t)).role("heading").level(2)); }
        body.child(t.text(&self.text).font(d::label(t)).wrap_anywhere().selectable(true))
    }
}
