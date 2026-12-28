//! A PDF stays in its worker while the preview is open. Only the visible page crosses into Rune.
use super::*;
use js_sys::{Array, Function, Promise, Uint8Array};
use std::{cell::{Cell, OnceCell}, rc::Weak};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, Url, Worker, WorkerOptions, WorkerType};

const FAILED: &str = "Could not display this page. Preview the PDF again.";

#[derive(Default)]
struct Session {
    worker: OnceCell<Worker>,
    cancel: Cell<Option<Function>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.get() { worker.terminate(); }
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.call0(&JsValue::UNDEFINED);
        }
    }
}

pub(in super::super) struct Viewer {
    source: Blob,
    session: Rc<Session>,
    pub page: Option<Page>,
}

pub(in super::super) struct Page {
    number: u32,
    count: u32,
    total: u32,
    pixels: ::rune::Pixels,
    zoom: bool,
    show_text: bool,
    text: String,
    printable: bool,
    preview: Option<Print>,
}

struct Print {
    bytes: Blob,
    url: OnceCell<String>,
}

impl Drop for Print {
    fn drop(&mut self) {
        if let Some(url) = self.url.get() { let _ = Url::revoke_object_url(url); }
    }
}

impl Print {
    fn url(&self) -> Result<String, JsValue> {
        if let Some(url) = self.url.get() { return Ok(url.clone()); }
        let url = Url::create_object_url_with_blob(&self.bytes)?;
        Ok(self.url.get_or_init(|| url).clone())
    }
}

#[derive(Clone)]
pub(in super::super) struct Request {
    session: Weak<Session>,
    source: Blob,
    number: u32,
    zoom: bool,
    print: bool,
}

impl Viewer {
    pub fn new(source: Blob) -> Self {
        Self { source, session: Rc::default(), page: None }
    }

    pub fn read_page(&mut self, number: u32, zoom: bool) -> Request {
        self.request(number, zoom, false)
    }

    fn request(&mut self, number: u32, zoom: bool, print: bool) -> Request {
        self.page = None;
        Request { session: Rc::downgrade(&self.session), source: self.source.clone(), number, zoom, print }
    }
}

impl Request {
    pub async fn render(self) -> Result<Page, String> {
        let session = self.session.upgrade().ok_or(FAILED)?;
        let edge = if self.zoom || self.print { 2560 } else { 1280 };
        let scale = web_sys::window().map_or(1.0, |window| window.device_pixel_ratio());
        let width = (f64::from(view_width(self.zoom)) * scale).ceil();
        let command = Array::of4(&self.number.into(), &edge.into(), &self.print.into(), &width.into());
        // Start after permission checks so even a failed import reaches the handlers below.
        if session.worker.get().is_none() {
            let options = WorkerOptions::new();
            options.set_type(WorkerType::Module);
            let worker = Worker::new_with_options("/inpage/read-pdf-worker.js", &options).map_err(|_| FAILED)?;
            session.worker.set(worker).map_err(|_| FAILED)?;
            command.push(&self.source);
        }
        let worker = session.worker.get().ok_or(FAILED)?;
        let pending = Promise::new(&mut |resolve, reject| {
            worker.set_onmessage(Some(&resolve));
            worker.set_onerror(Some(&reject));
            worker.set_onmessageerror(Some(&reject));
            if let Err(error) = worker.post_message(&command) {
                let _ = reject.call1(&JsValue::NULL, &error);
            }
            session.cancel.set(Some(reject));
        });
        drop(session);
        let event = JsFuture::from(pending).await.map_err(|_| FAILED)?;
        self.session.upgrade().ok_or(FAILED)?.cancel.take();
        let data = crate::get(&event, "data").and_then(JsCast::dyn_into::<Array>).map_err(|_| FAILED)?;
        self.decode(data, edge)
    }

    fn decode(self, data: Array, edge: u32) -> Result<Page, String> {
        // Total, reading limit, page number, width, height, BGRA, text, print availability and optional copy.
        let number = |i| data.get(i).as_f64().unwrap_or_default() as u32;
        let (total, width, height) = (number(0), number(3), number(4));
        let count = total.min(number(1));
        let bytes = data.get(5).dyn_into::<Uint8Array>().map_err(|_| FAILED)?;
        if number(2) != self.number || count < self.number || width.min(height) == 0
            || width.max(height) > edge || bytes.length() != 4 * width * height {
            return Err(FAILED.into());
        }
        let pixels = ::rune::Pixels::new();
        let mut rgba = bytes.to_vec();
        for pixel in rgba.chunks_exact_mut(4) { pixel.swap(0, 2); }
        pixels.set(width, height, rgba);
        let text = data.get(6).as_string().unwrap_or_default();
        let printable = data.get(7).as_bool() == Some(true);
        let preview = if self.print {
            let bytes = data.get(8).dyn_into::<Blob>().map_err(|_| FAILED)?;
            if !printable || bytes.size() == 0.0 || bytes.type_() != "application/pdf" { return Err(FAILED.into()); }
            Some(Print { bytes, url: OnceCell::new() })
        } else { None };
        Ok(Page { number: self.number, count, total, zoom: self.zoom, show_text: false, pixels, text, printable, preview })
    }
}

fn open(state: &mut State, number: u32, zoom: bool, print: bool) {
    let Some(panel) = state.pins.as_mut().filter(|p| !p.busy) else { return };
    let Some(file) = panel.preview.as_mut() else { return };
    let Some(source) = file.pdf.as_ref() else { return };
    let pdf = panel.viewer.get_or_insert_with(|| Viewer::new(source.clone()));
    let request = pdf.request(number, zoom, print);
    let action = Action::Page(file.id.clone(), file.selected.clone(), request);
    run(state, action);
}

pub(super) fn launch(s: &State) -> El {
    rows::action(s, "pdf-view", "View pages", false, true, Cue::Press, |s, _| open(s, 1, false, false))
}

fn export(s: &mut State, save: bool) {
    let Some(panel) = s.pins.as_mut().filter(|p| !p.busy) else { return };
    let Some(file) = &panel.preview else { return };
    let Some(pdf) = &panel.viewer else { return };
    let Some(page) = &pdf.page else { return };
    let Some(print) = &page.preview else { return };
    let id = file.id.clone();
    let selected = file.selected.clone();
    let action = if save {
        let stem = file.name.rsplit_once('.').map_or(file.name.as_str(), |(base, _)| base);
        let name = format!("{stem} page {}.pdf", page.number);
        let Ok(destination) = files::save::choose(&name) else {
            panel.error = "Chrome could not open the save dialog.".into();
            return;
        };
        Action::Save(Box::new(edit::Save::pdf(id, selected, pdf.source.clone(), print.bytes.clone(), destination)))
    } else {
        let Ok(url) = print.url() else {
            panel.error = "Chrome could not open this page.".into();
            return;
        };
        Action::Print(id, selected, url)
    };
    run(s, action);
}

impl Page {
    pub fn previewing(&self) -> bool { self.preview.is_some() }

    pub fn leave_preview(&mut self) -> bool { self.preview.take().is_some() }

    pub fn view(&self, s: &State, name: &str) -> El {
        let (n, zoom) = (self.number, self.zoom);
        if self.previewing() {
            let chrome = rows::action(s, "pdf-open", "Open in Chrome", false, true, Cue::Press, |s, _| export(s, false));
            let save = rows::action(s, "pdf-save", "Save PDF", true, true, Cue::Press, |s, _| export(s, true));
            return col().key("pdf-print-preview").w_full().gap(d::EDGE)
                .child(header(s, name))
                .child(rows::hint(s, format!("Page {n} will be saved as an image. Open it in Chrome to print. Choose a new name to avoid erasing an existing file.")))
                .child(rows::actions(chrome, save))
                .child(self.image());
        }
        let print = (!self.show_text).then(|| {
            rows::action(s, "pdf-print", "Print preview", false, self.printable, Cue::Press, move |s, _| open(s, n, zoom, true))
        });
        let body = col().gap(d::EDGE).child(header(s, name));
        self.reader(s, body, |s, _, n, zoom| open(s, n, zoom, false),
            |s| s.pins.as_mut()?.viewer.as_mut()?.page.as_mut(), print)
    }

    pub fn reader(&self, s: &State, body: El, go: fn(&mut State, &mut Tx, u32, bool),
        current: fn(&mut State) -> Option<&mut Page>, print: Option<El>) -> El {
        let t = s.preferences.typography();
        let (n, zoom) = (self.number, self.zoom);
        let nav = |key, label, target| rows::action(s, key, label, false, target > 0 && target <= self.count,
            Cue::Press, move |s, tx| go(s, tx, target, zoom));
        let pages = row().w_full().items_center().justify_between()
            .child(nav("pdf-prev", "Previous", n - 1))
            .child(t.text(format!("{n} of {}", self.count)).font(d::action(t)))
            .child(nav("pdf-next", "Next", n + 1));
        let mut body = body.key("pdf-page").w_full().child(pages);
        if self.total > self.count {
            body = body.child(rows::hint(s, format!("Showing the first {} of {} pages.", self.count, self.total)));
        }
        let mode = if self.show_text { "Show page" } else { "Page text" };
        let toggle = rows::action(s, "pdf-text", mode, false, !self.text.trim().is_empty(), Cue::Press, move |s, _| {
            if let Some(page) = current(s) {
                page.show_text = !page.show_text;
            }
        });
        if self.show_text {
            let actions = row().w_full().justify_end().child(toggle);
            return body.child(actions).child(t.text(&self.text).wrap_anywhere().selectable(true));
        }
        let size = if zoom { "Fit width" } else { "Zoom in" };
        let zoom_button = rows::action(s, "pdf-zoom", size, false, true, Cue::Press, move |s, tx| go(s, tx, n, !zoom));
        body = body.child(rows::actions(zoom_button, toggle).key("pdf-page-actions").children(print));
        body.child(self.image())
    }

    fn image(&self) -> El {
        let image = row().pixels(&self.pixels).label(format!("Page {}", self.number));
        if !self.zoom || self.previewing() { return image.w_full(); }
        row().w_full().scroll_x().child(image.w(view_width(true)))
    }
}

fn view_width(zoom: bool) -> f32 {
    let viewport = web_sys::window()
        .and_then(|window| window.inner_width().ok())
        .and_then(|width| width.as_f64())
        .unwrap_or(COLUMN as f64);
    let width = (viewport as f32 - 2.0 * d::INSET).clamp(d::TARGET, COLUMN);
    if zoom { width * 2.0 } else { width }
}
