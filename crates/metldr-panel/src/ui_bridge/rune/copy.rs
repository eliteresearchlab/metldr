//! A press resolves its payload from the current message. Cached controls retain only identities.
use super::{State, Updates, composer, conversations, markdown::{Tables, export}, pdf, theme::{self, Palette}};
use ::rune::{El, LiveRegion, el::icon, row};
use std::{borrow::Cow, cell::Cell, rc::Rc};
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::{JsFuture, spawn_local};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Target {
    Answer,
    Code(usize),
    FencedChart(usize),
    Table(usize),
    Collection(usize, Option<u32>),
    ActivityTable(u64),
    Chart(u64),
}

pub(super) struct Feedback {
    id: String,
    target: Target,
    content: Option<(std::ops::Range<usize>, u32)>,
    done: Cell<Option<bool>>,
}

fn revision(text: &str) -> u32 {
    crc32fast::hash(text.as_bytes())
}

impl Updates {
    pub(super) fn feedback(&self, id: &str, text: Option<&str>) -> Option<(Target, bool)> {
        let copy = self.copy.borrow();
        let copy = copy.as_ref()?;
        let done = copy.done.get()?;
        if copy.id != id { return None; }
        if let Some((span, hash)) = &copy.content {
            let text = text?;
            if (copy.target == Target::Answer && span.end != text.len()) || revision(text.get(span.clone())?) != *hash {
                return None;
            }
        }
        Some((copy.target, done))
    }
}

fn write(text: &str) -> Result<JsFuture, JsValue> {
    let navigator = crate::get(&js_sys::global(), "navigator")?;
    let clipboard = crate::get(&navigator, "clipboard")?;
    crate::promise(crate::call(&clipboard, "writeText", &[text.into()])?)
}

/// Start the write during user activation. The caller only accepts updates for the same request.
pub(super) fn submit(text: Option<&str>, respond: impl Fn(Option<bool>) + 'static) {
    let pending = text.and_then(|text| write(text).ok());
    spawn_local(async move {
        let success = match pending {
            Some(write) => write.await.is_ok(),
            None => false,
        };
        respond(Some(success));
        crate::pause(1800).await;
        respond(None);
    });
}

pub(super) fn control(label: &'static str, result: Option<bool>, p: &Palette) -> El {
    let name = match result {
        Some(false) => "Copy failed. Try again",
        Some(true) => "Copied",
        None => label,
    };
    let size = theme::settings::GLYPH;
    let idle = icon(&pdf::COPY, size).color(p.ink_2).group_color(p.ink);
    let success = icon(&composer::CHECK, size).color(p.ink).absolute(0.0, 0.0);
    let failure = icon(&conversations::CLOSE, size).color(p.red).absolute(0.0, 0.0);
    let slot = row().size(size, size)
        .child(theme::chat::feedback_icon(idle, result.is_none()))
        .child(theme::chat::feedback_icon(success, result == Some(true)))
        .child(theme::chat::feedback_icon(failure, result == Some(false)));
    row()
        .size(theme::TARGET, theme::TARGET)
        .min_w(theme::TARGET)
        .center()
        .hover_group()
        .press_scale(theme::PRESS_SCALE)
        .label(name)
        .live_region(LiveRegion::Polite)
        .child(slot)
}

pub(super) fn button(tables: Tables<'_>, target: Target, p: &Palette) -> El {
    let label = match target {
        Target::Answer => "Copy answer",
        Target::Code(_) => "Copy code",
        Target::Chart(_) | Target::FencedChart(_) => "Copy chart",
        _ => "Copy table",
    };
    let result = tables.feedback.filter(|(at, _)| *at == target).map(|(_, ok)| ok);
    let id = tables.id.to_owned();
    let control = control(label, result, p).key(format!("copy-{target:?}:{id}"));
    metldr_ui::button::button(control, Default::default(), move |state: &mut State, _| {
        state.sound(crate::interaction_audio::Cue::Press);
        let Some(updates) = &state.updates else { return };
        let presentation = updates.presentation.borrow();
        let text = match target {
            Target::Answer | Target::Code(_) | Target::FencedChart(_) | Target::Table(_) => presentation.messages.messages.iter()
                .find(|message| message.id() == id).and_then(|m| m.text()),
            _ => None,
        };
        let mut content = None;
        let payload = match target {
            Target::Answer => text.map(|text| {
                content = Some((0..text.len(), revision(text)));
                Cow::Borrowed(text)
            }),
            Target::Code(_) | Target::FencedChart(_) | Target::Table(_) => text.and_then(|source| {
                let (range, events) = super::markdown::block(source, target)?;
                let raw = source.get(range.clone())?;
                content = Some((range, revision(raw)));
                match target {
                    Target::FencedChart(_) => Some(Cow::Borrowed(raw)),
                    Target::Table(_) => export::copy_rows(events).map(Cow::Owned),
                    _ => super::markdown::code(events).map(Cow::Owned),
                }
            }),
            Target::Chart(token) => state.activities.chart_html(&id, token).map(Cow::Owned),
            _ => export::clipboard(state, &id, target).map(Cow::Owned),
        };
        let copy = Rc::new(Feedback {
            id: id.clone(),
            target,
            content,
            done: Cell::new(None),
        });
        let current = Rc::downgrade(&copy);
        updates.copy.replace(Some(copy));
        let updates = Rc::downgrade(updates);
        submit(payload.as_deref(), move |result| {
            // Replacing the request drops its only strong handle, including during the reset delay.
            let (Some(copy), Some(updates)) = (current.upgrade(), updates.upgrade()) else { return };
            if updates.closed.get() { return; }
            copy.done.set(result);
            if result.is_none() { updates.copy.take(); }
            updates.changed();
        });
    })
}
