//! The file name and preview stay in the panel. Only the re-encoded JPEG goes to the gateway.
use super::*;
pub(super) mod archive;
use metldr_core::gateway::{PICTURE_BYTES, PICTURE_LIMIT, PICTURES};
use serde::{Deserialize, Serialize};
use std::ops::Range;

thread_local! {
    static CHAT_VISIBLE: Cell<bool> = const { Cell::new(false) };
    static FOCUSED: Cell<bool> = const { Cell::new(false) };
    static ROOM: Cell<(usize, usize, usize)> = const { Cell::new((PICTURE_BYTES, STORED, PICTURES)) };
}

pub(super) fn input(state: &State) {
    let visible = state.pins.is_none() && !state.projects.open && !state.settings_open && !state.stats_open && !state.tasks.open();
    CHAT_VISIBLE.set(visible);
    FOCUSED.set(visible && state.gateway().is_some() && state.draft.focused);
    ROOM.set(state.gateway().map_or((PICTURE_BYTES, STORED, PICTURES), |g| g.pictures.room()));
}

#[wasm_bindgen]
pub fn rune_picture_paste(has_text: bool) -> bool {
    FOCUSED.get() && !has_text
}

#[wasm_bindgen]
pub fn rune_picture_room(files: usize) -> usize {
    let (request, stored, _) = ROOM.get();
    let preview = (32_usize * 32 * 4).div_ceil(3) * 4;
    request.min(stored.saturating_sub(files.saturating_mul(preview)))
}

const STORED: usize = 4 << 20;
const FULL: &str = "A chat can keep up to 4 MiB of pictures.";
pub(super) const CHANGED: &str = "Your pictures changed while this was being sent. Send it again.";

pub(super) fn rune_picture_type(header: &[u8]) -> String {
    match header {
        [0x89, b'P', b'N', b'G', 13, 10, 26, 10, ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [b'%', b'P', b'D', b'F', b'-', ..] => "application/pdf",
        _ => "",
    }
    .into()
}

// Check the whole selection before the browser decodes a picture or opens a PDF.
// A filename can suggest a PDF only when the bytes do not identify another format.
#[wasm_bindgen]
pub async fn rune_attachment_types(files: js_sys::Array, paste: bool) -> Result<Vec<String>, JsValue> {
    let count = files.length() as usize;
    if count > PICTURES {
        return Err("Attach up to four pictures at a time.".into());
    }
    let mut types = Vec::with_capacity(count);
    for item in files.iter() {
        let file = item.dyn_into::<web_sys::File>()?;
        let head = file.slice_with_i32_and_i32(0, 12)?;
        let bytes = wasm_bindgen_futures::JsFuture::from(head.array_buffer()).await?;
        let kind = rune_picture_type(&js_sys::Uint8Array::new(&bytes).to_vec());
        let pdf = kind == "application/pdf" || (kind.is_empty()
            && (file.type_() == "application/pdf" || file.name().to_ascii_lowercase().ends_with(".pdf")));
        if pdf && !paste {
            if count != 1 {
                return Err("Choose one PDF by itself.".into());
            }
            return Ok(vec!["application/pdf".into()]);
        }
        if !kind.starts_with("image/") {
            return Err("Choose a PNG, JPEG, WebP or GIF picture.".into());
        }
        if file.size() > 16.0 * 1024.0 * 1024.0 {
            return Err("Choose a picture no larger than 16 MiB.".into());
        }
        types.push(kind);
    }
    let (_, _, slots) = ROOM.get();
    if count > slots {
        return Err(PICTURE_LIMIT.into());
    }
    Ok(types)
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace = Uint8Array, js_name = fromBase64)]
    fn decode(text: &str) -> Result<js_sys::Uint8Array, JsValue>;
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Picture {
    id: String,
    name: String,
    #[serde(skip)]
    unread: bool,
    #[serde(skip)]
    data: String,
    #[serde(skip)]
    preview: String,
    #[serde(skip)]
    pixels: std::cell::OnceCell<::rune::Pixels>,
}

impl Picture {
    fn row(&self, state: &State) -> El {
        if self.unread || self.data.is_empty() {
            let notice = if self.unread { "Picture could not load" } else { "Picture no longer kept" };
            return state.preferences.typography().text(format!("{notice} · {}", self.name))
                .color(state.preferences.palette().ink_2).wrap();
        }
        let pixels = self.pixels.get_or_init(|| {
            let pixels = ::rune::Pixels::new();
            if let Ok(bytes) = decode(&self.preview)
                && bytes.length() == 32 * 32 * 4
            {
                pixels.set(32, 32, bytes.to_vec());
            }
            pixels
        });
        let name = state
            .preferences
            .typography()
            .text(&self.name)
            .color(state.preferences.palette().ink_2)
            .shrink()
            .truncate();
        row().center_y().shrink().gap(8.0).child(row().size(32.0, 32.0).pixels(pixels)).child(name)
    }

    fn bytes(&self) -> usize {
        self.data.len() + self.preview.len()
    }
}

/// A question's place in the visible history and, while retained, in the model's history.
/// The two differ because summaries and searches also appear in the thread.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Batch {
    pub shown: usize,
    pub turn: Option<usize>,
    pub files: Rc<Vec<Picture>>,
}

/// A transient failure is distinct from a completed read that found no record.
pub(super) fn unread(batches: &mut [Batch]) {
    for batch in batches {
        for file in Rc::get_mut(&mut batch.files).unwrap() {
            file.unread = true;
        }
    }
}

impl Batch {
    pub fn unread(&self) -> bool {
        self.files.iter().any(|file| file.unread)
    }

    pub fn missing(&self) -> bool {
        self.files.iter().any(|file| file.unread || file.data.is_empty())
    }

    pub fn kept_turn(&self, removed: &Range<usize>) -> Option<usize> {
        let n = self.turn?;
        // The opening page stays pinned when the window moves, but its pictures expire.
        if !removed.is_empty() && n < removed.end {
            return None;
        }
        Some(n - removed.len())
    }
}

/// Keep whole questions, most recent first, without duplicating their image buffers.
fn window<'a>(batches: &'a [Batch], removed: Range<usize>) -> impl Iterator<Item = (usize, &'a [Picture])> {
    let (mut count, mut bytes) = (PICTURES, PICTURE_BYTES);
    batches
        .iter()
        .rev()
        .filter(|batch| !batch.missing())
        .filter_map(move |batch| Some((batch.kept_turn(&removed)?, batch.files.as_slice())))
        .take_while(move |(_, files)| {
            let size = files.iter().map(|p| p.data.len()).sum::<usize>();
            if files.len() > count || size > bytes {
                return false;
            }
            count -= files.len();
            bytes -= size;
            true
        })
}

#[derive(Default)]
pub(super) struct Pictures {
    pub draft: RefCell<Vec<Picture>>,
    pub history: RefCell<Vec<Batch>>,
    pub loading: Cell<bool>,
    pub probe: Cell<Option<u64>>,
    pub supported: Cell<Option<bool>>,
}

impl Pictures {
    pub fn ready(&self) -> bool {
        !self.loading.get() && (self.draft.borrow().is_empty()
            || (self.probe.get().is_none() && self.supported.get() != Some(false)))
    }

    /// Release the bytes when the question leaves the saved history, even if
    /// the reader keeps this panel open.
    pub fn retain_from(&self, first: usize) {
        self.history.borrow_mut().retain(|batch| batch.shown >= first);
    }

    fn used(&self) -> usize {
        self.history.borrow().iter().flat_map(|b| b.files.iter()).map(Picture::bytes).sum()
    }

    fn room(&self) -> (usize, usize, usize) {
        let draft = self.draft.borrow();
        let request = PICTURE_BYTES.saturating_sub(draft.iter().map(|p| p.data.len()).sum());
        let stored = STORED.saturating_sub(self.used() + draft.iter().map(Picture::bytes).sum::<usize>());
        (request, stored, PICTURES.saturating_sub(draft.len()))
    }

    fn can_attach(&self) -> Result<(), &'static str> {
        if self.history.borrow().iter().any(Batch::unread) {
            return Err("Reopen this chat to load its pictures before attaching another.");
        }
        Ok(())
    }

    pub fn check_size(&self, extra: &[Picture]) -> Result<(), FlowError> {
        if self.used() + extra.iter().map(Picture::bytes).sum::<usize>() > STORED {
            return Err(FlowError::Host(FULL.into()));
        }
        Ok(())
    }

    /// The attached pictures, to tell whether they changed since the reader pressed Send.
    pub fn ids(&self) -> Vec<String> {
        self.draft.borrow().iter().map(|p| p.id.clone()).collect()
    }

    pub fn take(&self) -> Result<Rc<Vec<Picture>>, FlowError> {
        if !self.draft.borrow().is_empty() {
            self.can_attach().map_err(|message| FlowError::Host(message.into()))?;
        }
        self.check_size(&self.draft.borrow())?;
        Ok(Rc::new(self.draft.take()))
    }

    fn add(&self, file: Picture) -> Result<(), &'static str> {
        self.can_attach()?;
        let mut draft = self.draft.borrow_mut();
        if draft.len() >= PICTURES
            || draft.iter().map(|p| p.data.len()).sum::<usize>() + file.data.len() > PICTURE_BYTES
        {
            return Err(PICTURE_LIMIT);
        }
        if self.used() + draft.iter().map(Picture::bytes).sum::<usize>() + file.bytes() > STORED {
            return Err(FULL);
        }
        draft.push(file);
        Ok(())
    }

    /// Attach directly to the browser port object so picture data never goes through
    /// the companion's bounded text serializer.
    pub fn include(
        &self,
        request: &JsValue,
        at: usize,
        shown: usize,
        removed: Range<usize>,
    ) -> Result<(), FlowError> {
        let mut history = self.history.borrow_mut();
        if history.is_empty() {
            return Ok(());
        }
        let failure = |_| FlowError::Host("The picture could not be attached.".into());
        let messages: js_sys::Array = crate::get(request, "messages").map_err(failure)?.unchecked_into();
        for batch in history.iter_mut() {
            // A new question replaces an unanswered turn. Its picture stays in the thread.
            if batch.turn == Some(at) {
                batch.turn = None;
            }
            if batch.shown == shown {
                batch.turn = Some(at);
            }
        }
        if self.supported.get() == Some(false) && !history.iter().any(|batch| batch.turn == Some(at)) {
            return Ok(());
        }
        for (index, files) in window(&history, removed) {
            let message = messages.get(index as u32);
            let data: js_sys::Array = files.iter().map(|p| JsValue::from_str(&p.data)).collect();
            js_sys::Reflect::set(&message, &"pictures".into(), &data).map_err(failure)?;
        }
        Ok(())
    }

    pub fn pending(&self, state: &State) -> Vec<El> {
        let p = state.preferences.palette();
        let mut rows: Vec<_> = self.draft
            .borrow()
            .iter()
            .enumerate()
            .map(|(n, file)| {
                let chip = row()
                    .key(format!("picture-{n}"))
                    .shrink()
                    .center_y()
                    .min_h(44.0)
                    .min_w(44.0)
                    .px(8.0)
                    .gap(8.0)
                    .radius(composer::key_radius(p))
                    .fill(p.field)
                    .hover(p.hover)
                    .focus_highlight(p.hover)
                    .press(p.line_strong)
                    .press_scale(theme::PRESS_SCALE)
                    .label(format!("Remove {}", file.name))
                    .child(file.row(state))
                    .child(::rune::el::icon(&conversations::CLOSE, 14.0).color(p.ink_2));
                let chip = metldr_ui::button::button(chip, Default::default(), move |state: &mut State, tx| {
                    if let Some(gateway) = state.gateway() {
                        let mut draft = gateway.pictures.draft.borrow_mut();
                        if n < draft.len() {
                            draft.remove(n);
                        }
                    }
                    tx.focus("rune-composer-field");
                });
                row().w_full().child(chip)
            })
            .collect();
        if !rows.is_empty() && self.supported.get() == Some(false) && let Some(gateway) = state.gateway() {
            let warning = format!("{} cannot read pictures, so choose another model.", gateway.route());
            rows.push(state.preferences.typography().text(warning).wrap().color(p.ink).role("status"));
        }
        rows
    }

    pub fn question(&self, state: &State, shown: usize, body: El) -> El {
        let history = self.history.borrow();
        let Some(batch) = history.iter().find(|b| b.shown == shown) else { return body };
        let previews = batch.files.iter().map(|file| {
            let row = file.row(state);
            if file.unread || file.data.is_empty() { row } else { row.label(file.name.clone()) }
        });
        col().shrink().gap(6.0).children(previews).child(body)
    }
}

#[wasm_bindgen]
pub fn rune_picture_loading(loading: bool) -> bool {
    // A dropped PDF starts a summary. Never treat a drop on another screen as a chat request.
    if loading && !CHAT_VISIBLE.get() { return false; }
    HOST.with_borrow(|host| {
        if let Some(host) = host {
            host.update(move |state, _| {
                if let Some(gateway) = state.gateway() {
                    gateway.pictures.loading.set(loading);
                }
            });
        }
    });
    true
}

pub(super) fn attach(state: &State, name: String, data: String, preview: String) -> Result<(), &'static str> {
    let gateway = state.gateway().ok_or("Photos and files are unavailable.")?;
    let id = identity().map_err(|_| "The picture could not be attached.")?;
    gateway.pictures.add(Picture { id, name, data, preview, unread: false, pixels: Default::default() })?;
    if gateway.pictures.draft.borrow().len() == 1 { gateway.check_pictures(); }
    Ok(())
}

#[wasm_bindgen]
pub fn rune_chat_picture(name: String, data: String, preview: String, error: Option<String>) {
    HOST.with_borrow(|host| {
        if let Some(host) = host {
            host.update(move |state, tx| {
                tx.focus("rune-composer-field");
                if let Some(error) = error {
                    return state.fail(FlowError::Host(error));
                }
                if let Err(reason) = attach(state, name, data, preview) {
                    state.fail(FlowError::Host(reason.into()));
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_follow_the_retained_question_and_fit_as_a_group() {
        let batch = |n, bytes| Batch {
            shown: n / 2,
            turn: Some(n),
            files: Rc::new(vec![Picture {
                id: "a".into(), name: "a".into(), unread: false,
                data: "a".repeat(bytes),
                preview: String::new(),
                pixels: Default::default(),
            }]),
        };
        let batches = [batch(0, PICTURE_BYTES), batch(2, 4), batch(4, 4), batch(6, 4)];
        assert_eq!(window(&batches, 2..2).count(), 3);
        assert_eq!(window(&batches, 2..4).map(|(n, _)| n).collect::<Vec<_>>(), [4, 2]);
    }

    #[test]
    fn checks_the_draft_and_stored_previews_before_adding_a_picture() {
        let picture = || Picture {
            id: "a".into(), name: "a".into(), unread: false,
            data: "a".repeat(PICTURE_BYTES / 4),
            preview: "b".repeat(64),
            pixels: Default::default(),
        };
        let chat = Pictures::default();
        for _ in 0..PICTURES { chat.add(picture()).unwrap(); }
        assert_eq!(chat.room().2, 0);
        assert_eq!(chat.add(picture()), Err(PICTURE_LIMIT));
        chat.history.borrow_mut().push(Batch { shown: 0, turn: Some(0), files: Rc::new(chat.draft.take()) });
        for _ in 1..PICTURES { chat.add(picture()).unwrap(); }
        assert_eq!(chat.room().2, 1);
        assert_eq!(chat.add(picture()), Err(FULL));
        let raw = serde_json::to_string(&*chat.history.borrow()).unwrap();
        assert!(raw.len() < 256 && !raw.contains("data") && !raw.contains("preview"));
        // The destination tab has less room than the one where the draft began.
        let previous = chat.history.borrow()[0].clone();
        chat.history.borrow_mut().push(previous);
        assert!(chat.check_size(&[]).is_err());
        assert!(chat.take().is_err());
        assert_eq!(chat.draft.borrow().len(), PICTURES - 1);
        chat.retain_from(1);
        assert_eq!(chat.used(), 0);
        assert!(chat.add(picture()).is_ok());
    }

    #[test]
    fn pasted_cells_keep_only_the_text_and_a_blurred_prompt_takes_nothing() {
        FOCUSED.set(true);
        assert!(!rune_picture_paste(true));
        assert!(rune_picture_paste(false));
        FOCUSED.set(false);
        assert!(!rune_picture_paste(false));
    }

    #[test]
    fn only_raster_signatures_or_a_pdf_pass() {
        assert_eq!(rune_picture_type(b"\x89PNG\r\n\x1a\n"), "image/png");
        assert_eq!(rune_picture_type(&[255, 216, 255]), "image/jpeg");
        assert_eq!(rune_picture_type(b"GIF89a"), "image/gif");
        assert_eq!(rune_picture_type(b"RIFF1234WEBP"), "image/webp");
        assert_eq!(rune_picture_type(b"RIFF1234WAVE"), "");
        assert_eq!(rune_picture_type(b"<svg>"), "");
    }
}
