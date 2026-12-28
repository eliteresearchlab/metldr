//! A PDF stays in its worker while the preview is open. Only the visible page crosses into Rune.
use super::*;
use js_sys::{Array, Function, Promise, Uint8Array};
use std::{cell::{Cell, OnceCell}, rc::Weak};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, Worker, WorkerOptions, WorkerType};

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

pub(super) struct Viewer {
    source: Blob,
    session: Rc<Session>,
    pub page: Option<Page>,
}

pub(super) struct Page {
    number: u32,
    count: u32,
    total: u32,
    pixels: ::rune::Pixels,
    zoom: bool,
    show_text: bool,
    text: String,
}

#[derive(Clone)]
pub(super) struct Request {
    session: Weak<Session>,
    source: Blob,
    number: u32,
    zoom: bool,
}

impl Viewer {
    pub fn new(source: Blob) -> Self {
        Self { source, session: Rc::default(), page: None }
    }

    fn request(&mut self, number: u32, zoom: bool) -> Request {
        self.page = None;
        Request { session: Rc::downgrade(&self.session), source: self.source.clone(), number, zoom }
    }
}

impl Request {
    pub async fn render(self) -> Result<Page, String> {
        let session = self.session.upgrade().ok_or(FAILED)?;
        let edge = if self.zoom { 2560 } else { 1280 };
        let command = Array::of2(&self.number.into(), &edge.into());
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
        // The worker sends total pages, page number, width, height, BGRA, text and the reading limit.
        let number = |i| data.get(i).as_f64().unwrap_or_default() as u32;
        let (total, width, height) = (number(0), number(2), number(3));
        let count = total.min(number(6));
        let bytes = data.get(4).dyn_into::<Uint8Array>().map_err(|_| FAILED)?;
        if number(1) != self.number || count < self.number || width.min(height) == 0
            || width.max(height) > edge || bytes.length() != 4 * width * height {
            return Err(FAILED.into());
        }
        let pixels = ::rune::Pixels::new();
        let mut rgba = bytes.to_vec();
        for pixel in rgba.chunks_exact_mut(4) { pixel.swap(0, 2); }
        pixels.set(width, height, rgba);
        let text = data.get(5).as_string().unwrap_or_default();
        Ok(Page { number: self.number, count, total, zoom: self.zoom, show_text: false, pixels, text })
    }
}

fn open(state: &mut State, number: u32, zoom: bool) {
    let Some(panel) = state.pins.as_mut().filter(|p| !p.busy) else { return };
    let Some(file) = panel.preview.as_mut() else { return };
    let Some(source) = file.pdf.as_ref() else { return };
    let pdf = panel.viewer.get_or_insert_with(|| Viewer::new(source.clone()));
    let request = pdf.request(number, zoom);
    let action = Action::Page(file.id.clone(), file.selected.clone(), request);
    run(state, action);
}

pub(super) fn launch(s: &State) -> El {
    rows::action(s, "pdf-view", "View pages", false, true, Cue::Press, |s, _| open(s, 1, false))
}

impl Page {
    pub fn view(&self, s: &State, name: &str) -> El {
        let t = s.preferences.typography();
        let (n, zoom) = (self.number, self.zoom);
        let nav = |key, label, target| rows::action(s, key, label, false, target > 0 && target <= self.count,
            Cue::Press, move |s, _| open(s, target, zoom));
        let pages = row().w_full().items_center().justify_between()
            .child(nav("pdf-prev", "Previous", n - 1))
            .child(t.text(format!("{n} of {}", self.count)).font(d::action(t)))
            .child(nav("pdf-next", "Next", n + 1));
        let mut body = col().key("pdf-page").w_full().gap(d::EDGE).child(header(s, name)).child(pages);
        if self.total > self.count {
            body = body.child(rows::hint(s, format!("Showing the first {} of {} pages.", self.count, self.total)));
        }
        let mode = if self.show_text { "Show page" } else { "Page text" };
        let toggle = rows::action(s, "pdf-text", mode, false, !self.text.trim().is_empty(), Cue::Press, |s, _| {
            if let Some(page) = s.pins.as_mut().and_then(|p| p.viewer.as_mut()).and_then(|pdf| pdf.page.as_mut()) {
                page.show_text = !page.show_text;
            }
        });
        if self.show_text {
            let actions = row().w_full().justify_end().child(toggle);
            return body.child(actions).child(t.text(&self.text).wrap_anywhere().selectable(true));
        }
        let size = if zoom { "Fit width" } else { "Zoom in" };
        let zoom_button = rows::action(s, "pdf-zoom", size, false, true, Cue::Press, move |s, _| open(s, n, !zoom));
        body = body.child(rows::actions(zoom_button, toggle).key("pdf-page-actions"));
        body.child(self.image())
    }

    fn image(&self) -> El {
        let image = row().pixels(&self.pixels).label(format!("Page {}", self.number));
        if !self.zoom { return image.w_full(); }
        let viewport = web_sys::window()
            .and_then(|window| window.inner_width().ok())
            .and_then(|width| width.as_f64())
            .unwrap_or(COLUMN as f64);
        let width = (viewport as f32 - 2.0 * d::INSET).clamp(d::TARGET, COLUMN);
        row().w_full().scroll_x().child(image.w(width * 2.0))
    }
}
