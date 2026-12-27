//! The file name and preview stay in the panel. Only the re-encoded JPEG goes to the gateway.
use super::*;
use metldr_core::gateway::{PICTURE_BYTES, PICTURE_LIMIT, PICTURES};
use serde::{Deserialize, Serialize};
use std::ops::Range;

const STORED: usize = 4 << 20;
const FULL: &str = "A chat can keep up to 4 MiB of pictures.";

#[wasm_bindgen]
pub fn rune_picture_type(header: &[u8]) -> String {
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

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace = Uint8Array, js_name = fromBase64)]
    fn decode(text: &str) -> Result<js_sys::Uint8Array, JsValue>;
}

#[derive(Serialize, Deserialize)]
pub(super) struct Picture {
    name: String,
    data: String,
    preview: String,
    #[serde(skip)]
    pixels: std::cell::OnceCell<::rune::Pixels>,
}

impl Picture {
    fn row(&self, state: &State) -> El {
        let pixels = self.pixels.get_or_init(|| {
            let pixels = ::rune::Pixels::new();
            if let Ok(bytes) = decode(&self.preview)
                && bytes.length() == 64 * 64 * 4
            {
                pixels.set(64, 64, bytes.to_vec());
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
        self.data.len() + self.preview.len() + self.name.len()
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

impl Batch {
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
}

impl Pictures {
    fn add(&self, file: Picture) -> Result<(), &'static str> {
        let mut draft = self.draft.borrow_mut();
        if draft.len() >= PICTURES
            || draft.iter().map(|p| p.data.len()).sum::<usize>() + file.data.len() > PICTURE_BYTES
        {
            return Err(PICTURE_LIMIT);
        }
        let history = self.history.borrow();
        let kept = history.iter().flat_map(|b| b.files.iter()).chain(draft.iter());
        if kept.map(Picture::bytes).sum::<usize>() + file.bytes() > STORED {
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
        for (index, files) in window(&history, removed) {
            let message = messages.get(index as u32);
            let data: js_sys::Array = files.iter().map(|p| JsValue::from_str(&p.data)).collect();
            js_sys::Reflect::set(&message, &"pictures".into(), &data).map_err(failure)?;
        }
        Ok(())
    }

    pub fn pending(&self, state: &State) -> Vec<El> {
        let p = state.preferences.palette();
        self.draft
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
            .collect()
    }

    pub fn question(&self, state: &State, shown: usize, body: El) -> El {
        let history = self.history.borrow();
        let Some(batch) = history.iter().find(|b| b.shown == shown) else { return body };
        let previews = batch.files.iter().map(|file| file.row(state).label(file.name.clone()));
        col().shrink().gap(6.0).children(previews).child(body)
    }
}

#[wasm_bindgen]
pub fn rune_picture_loading(loading: bool) {
    HOST.with_borrow(|host| {
        if let Some(host) = host {
            host.update(move |state, _| {
                if let Some(gateway) = state.gateway() {
                    gateway.pictures.loading.set(loading);
                }
            });
        }
    });
}

#[wasm_bindgen]
pub fn rune_chat_picture(name: String, data: String, preview: String, error: Option<String>) {
    HOST.with_borrow(|host| {
        if let Some(host) = host {
            host.update(move |state, tx| {
                let Some(gateway) = state.gateway() else {
                    return state.fail(FlowError::Host("Photos and files are unavailable.".into()));
                };
                tx.focus("rune-composer-field");
                if let Some(error) = error {
                    return state.fail(FlowError::Host(error));
                }
                let file = Picture { name, data, preview, pixels: Default::default() };
                if let Err(reason) = gateway.pictures.add(file) {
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
                name: "a".into(),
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
            name: "a".into(),
            data: "a".repeat(PICTURE_BYTES / 4),
            preview: "b".repeat(64),
            pixels: Default::default(),
        };
        let chat = Pictures::default();
        for _ in 0..PICTURES { chat.add(picture()).unwrap(); }
        assert_eq!(chat.add(picture()), Err(PICTURE_LIMIT));
        chat.history.borrow_mut().push(Batch { shown: 0, turn: Some(0), files: Rc::new(chat.draft.take()) });
        for _ in 1..PICTURES { chat.add(picture()).unwrap(); }
        assert_eq!(chat.add(picture()), Err(FULL));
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
