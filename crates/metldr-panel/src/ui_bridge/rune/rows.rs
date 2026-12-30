//! Settings rows. Only fields, the primary action and the active destination have a fill at rest.
use super::{State, Tx, theme::{self, settings as d, ThemeCaret, Palette}};
use ::rune::{El, Icon, TextEdit, row, col, el, text_input};
use crate::interaction_audio::Cue;
use metldr_ui::{button, choice, dialog, field, select};
use super::glyphs;
use std::rc::Rc;

const PAIR: Icon = Icon {
    name: "settings-pair", view: 16.0,
    body: r#"<path d="m4.8 6 3.2-3.2L11.2 6m-6.4 4 3.2 3.2 3.2-3.2" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub(super) const EXTERNAL: Icon = Icon {
    name: "settings-external", view: 16.0,
    body: r#"<path d="M4 12 12 4M5 4h7v7" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(super) fn chevron(p: &Palette, back: bool) -> El {
    el::icon(&super::composer::CHEVRON, if back { d::ICON } else { d::GLYPH })
        .icon_rotation(if back { 1.0 } else { -1.0 } * std::f32::consts::FRAC_PI_2).color(p.ink_2)
}

pub(super) fn file_header(s: &State, key: &str, label: &str, name: &str, back: fn(&mut State, &mut Tx)) -> El {
    let (p, t) = (s.preferences.palette(), s.preferences.typography());
    let cancel = row().key(key).label(label).size(d::TARGET, d::TARGET)
        .center().radius(theme::chat::ROW).child(chevron(p, true));
    row().w_full().gap(d::HINT).items_center()
        .child(button(s, cancel, true, Cue::Press, back))
        .child(t.text(name).font(d::group(t)).role("heading").grow(1.0).shrink().min_w(0.0).wrap_anywhere())
}

pub(super) fn group(s: &State, name: &str, level: u32, body: El) -> El {
    let t = s.preferences.typography();
    let heading = t.text(name).font(d::group(t)).role("heading").level(level);
    col().w_full().gap(d::HINT).child(heading).child(body)
}

/// One group's ground: the same edged surface the data notice uses.
pub(super) fn surface(s: &State) -> El {
    let p = s.preferences.palette();
    col().w_full().radius(if p.crafted() { d::RADIUS } else { theme::chat::MENU })
        .fill(theme::chat::prompt(p)).border(d::RULE, p.line)
}

pub(super) fn card(s: &State, body: El) -> El {
    surface(s).px(d::EDGE).child(body)
}

pub(super) fn list(s: &State, items: impl IntoIterator<Item=El>) -> El {
    let mut out = surface(s).px(d::EDGE).py(d::MENU_PAD);
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out = out.child(el().w_full().h(d::RULE).mt(-d::RULE).fill(s.preferences.palette().line));
        }
        out = out.child(item);
    }
    out
}

pub(super) fn hint(s: &State, text: impl Into<String>) -> El {
    let t = s.preferences.typography();
    t.text(text).font(d::hint(t)).color(s.preferences.palette().ink_2).wrap_anywhere()
}

pub(super) fn status(s: &State, text: impl Into<String>, error: bool) -> El {
    let line = hint(s, text);
    if error { line.role("alert").color(s.preferences.palette().red) } else { line.role("status") }
}

pub(super) fn feedback(el: El, p: &Palette, enabled: bool) -> El {
    if !enabled { return el; }
    let el = el.hover(p.hover).press(p.press);
    if p.molded() || p.retro() { el.press_travel(d::FOCUS) } else { el.press_scale(theme::PRESS_SCALE) }
}

pub(super) fn button(s: &State, el: El, enabled: bool, cue: Cue, run: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let props = button::Props { disabled: !enabled, ..Default::default() };
    button::button(feedback(el, s.preferences.palette(), enabled), props, move |s: &mut State, tx| {
        s.sound(cue);
        run(s, tx)
    })
}

pub(super) fn highlight(item: El) -> El {
    // Inside a group its hover and focus stay clear of the edge.
    item.mx(-d::PAD).px(d::PAD).radius(theme::chat::ROW)
}

pub(super) fn entry(item: El, delete: El) -> El {
    row().w_full().gap(2.0 * d::EDGE).items_center().child(item.grow(1.0)).child(delete)
}

fn line(s: &State, key: impl Into<String>, label: &str, enabled: bool) -> El {
    let t = s.preferences.typography();
    let ink = if enabled { t.ink } else { s.preferences.palette().ink_2 };
    let key = key.into();
    let glyph = glyphs::of(&key).map(|icon| el::icon(icon, d::ICON).color(ink));
    highlight(row()).key(key).label(label).self_stretch().min_h(d::ROW).py(d::PAD).gap(d::EDGE).items_center().children(glyph)
        .child(t.legend(label).font(d::label(t)).color(ink).grow(1.0).min_w(0.0).wrap_anywhere())
}

pub(super) fn value(s: &State, key: impl Into<String>, label: &str, value: &str, current: bool,
    run: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let t = s.preferences.typography();
    let p = s.preferences.palette();
    let mut el = line(s, key, label, true);
    let ink = if current { p.ink } else { p.ink_2 };
    if current {
        el = el.fill(p.surface).checked(true).description("Current page");
    }
    if let Some(shortcut) = value.strip_prefix('/') {
        let (name, more) = shortcut.split_once(' ').unwrap_or((shortcut, ""));
        el = el.child(row().w_frac(d::VALUE).justify_end().items_center().gap(d::HINT)
            .child(t.text(format!("/{name}")).font(d::code(t)).color(ink).shrink().truncate())
            .children((!more.is_empty()).then(|| t.text(more).font(d::label(t)).color(ink))));
    } else if !value.is_empty() {
        el = el.label(format!("{label}, {value}")).child(t.text(value).font(d::label(t)).color(ink).shrink().truncate());
    }
    button(s, el.child(chevron(p, false)), true, Cue::Press, run)
}

/// A row that does one thing here, with what it does drawn at its end.
pub(super) fn command(s: &State, key: &str, label: &str, icon: &'static Icon, enabled: bool,
    run: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let el = line(s, key, label, enabled).child(el::icon(icon, d::GLYPH).color(s.preferences.palette().ink_2));
    button(s, el, enabled, Cue::Press, run)
}

pub(super) fn external(s: &State, key: &'static str, label: &str, enabled: bool, run: fn(&mut State, &mut Tx)) -> El {
    let el = line(s, key, label, enabled).description("Opens a new tab")
        .child(el::icon(&EXTERNAL, d::GLYPH).color(s.preferences.palette().ink_2));
    button(s, el, enabled, Cue::Press, run)
}

pub(super) fn switch(s: &State, key: impl Into<String>, label: &str, on: bool, enabled: bool,
    change: impl Fn(&mut State, bool, &mut Tx) + 'static) -> El {
    let p = s.preferences.palette();
    let (width, w, h, travel) = if p.molded() { d::SLIDER } else { d::SWITCH };
    let thumb = el().size(w, h).radius(if p.molded() { d::FOCUS } else { h / 2.0 })
        .fill(if on || p.molded() { p.surface } else { p.ink_3 }).offset(if on { travel } else { 0.0 }, 0.0);
    let thumb = if p.molded() { theme::detent(thumb.shadow(d::FOCUS, 0.0, p.lip)) } else { thumb };
    let track = row().size(width, h + d::MENU_PAD).padding(d::FOCUS)
        .radius(if p.molded() { d::RADIUS / 2.0 } else { d::PAD })
        .fill(if on { p.accent } else { p.field }).border(d::RULE, if on { p.accent } else { p.ink_3 }).child(thumb);
    choice::switch(feedback(line(s, key, label, enabled).child(track), p, enabled), !enabled, on, change)
}

pub(super) fn radio(s: &State, key: String, label: &str, detail: &str, checked: bool, enabled: bool,
    choose: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let p = s.preferences.palette();
    let t = s.preferences.typography();
    let dot = el().size(d::GLYPH, d::GLYPH).radius(d::GLYPH / 2.0)
        .border(if checked { d::RADIO } else { d::RULE }, if checked { p.accent } else { p.ink_2 });
    let words = col().grow(1.0).child(t.legend(label).font(d::label(t)).wrap()).child(hint(s, detail));
    let item = highlight(row()).key(key).label(label).description(detail).min_h(d::LIST_ROW).self_stretch()
        .items_center().gap(d::EDGE).py(d::PAD).child(dot).child(words);
    choice::radio(feedback(item, p, enabled), !enabled, checked, choose)
}

pub(super) fn action(s: &State, key: impl Into<String>, label: &str, primary: bool, enabled: bool,
    cue: Cue, run: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let p = s.preferences.palette();
    let t = s.preferences.typography();
    let ink = if !enabled { p.ink_2 } else if primary { p.page } else { p.ink };
    let mut el = row().key(key).label(label).min_h(d::TARGET).min_w(d::TARGET).items_center()
        .child(t.legend(label).font(d::action(t)).color(ink).wrap());
    if primary {
        el = el.px(d::ICON).radius(p.action_radius()).fill(if enabled { p.ink } else { p.field });
    } else {
        el = el.px(d::GAP).ml(-d::GAP);
    }
    let action = button(s, el, enabled, cue, run);
    if primary && enabled { action.hover(p.ink_2).press(p.ink_3) } else { action }
}

pub(super) fn pending(button: El, busy: bool) -> El {
    if busy { button.disabled(false).focusable(true).unavailable(true).busy(true) } else { button }
}

pub(super) fn actions(left: El, right: El) -> El {
    row().w_full().items_center().justify_between().gaps(d::PAD, d::INSET).flex_wrap().child(left).child(right)
}

pub(super) fn danger(s: &State, key: impl Into<String>, label: &str, enabled: bool,
    run: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let p = s.preferences.palette();
    let t = s.preferences.typography();
    let ink = if enabled { p.red } else { p.ink_2 };
    let el = row().key(key).label(label).min_h(d::ROW).min_w(d::TARGET).items_center()
        .child(t.legend(label).font(d::label(t)).color(ink).wrap());
    button(s, el, enabled, Cue::Release, run)
}

pub(super) struct Confirm {
    pub key: String,
    pub title: String,
    pub detail: Option<&'static str>,
    pub verb: &'static str,
    pub run: Box<dyn Fn(&mut State, &mut Tx)>,
}

pub(super) fn confirm(s: &State) -> Option<El> {
    let ask = s.confirm.as_ref()?;
    let p = s.preferences.palette();
    let t = s.preferences.typography();
    let cancel = action(s, "confirm-cancel", "Cancel", false, true, Cue::Press, |s, _| s.confirm = None);
    let accept = danger(s, "confirm-accept", ask.verb, true, |s, tx| {
        if let Some(ask) = s.confirm.take() { (ask.run)(s, tx); }
    });
    let body = col().key("settings-confirm").w_full().max_w(d::INDEX).padding(d::SIDE).gap(d::INSET)
        .fill(p.surface).radius(d::MENU_RADIUS)
        .child(t.text(&ask.title).font(d::group(t)).wrap()).children(ask.detail.map(|text| hint(s, text)))
        .child(actions(cancel, accept));
    let props = dialog::Props { alert: true, close_on_outside_press: false };
    Some(dialog::backdrop(dialog::dialog(body, &ask.title, ask.detail, &ask.key, props, |s: &mut State| s.confirm = None), p.scrim))
}

pub(super) fn input(s: &State, key: impl Into<String>, edit: &TextEdit, height: f32,
    edit_of: impl Fn(&mut State) -> &mut TextEdit + 'static) -> El {
    let p = s.preferences.palette();
    let t = s.preferences.typography();
    let input = text_input(edit, d::input(t, height == d::SITES)).key(key)
        .px(d::GAP).w_full().color(p.ink)
        .caret(p.ink, p.selection).theme_caret(p).on_edit(edit_of);
    if height > d::TARGET { input.min_h(height - 2.0 * d::PAD) }
    else { frame(input.single_line().min_h(d::TARGET).py(d::PAD), p) }
}

fn frame(el: El, p: &Palette) -> El {
    el.fill(p.field).border(d::RULE, p.line_strong).radius(d::RADIUS)
}

pub(super) fn field(s: &State, label: &str, control: El, height: f32, extra: Option<El>, error: Option<&str>) -> El {
    let t = s.preferences.typography();
    let p = s.preferences.palette();
    let title = t.legend(label).font(d::action(t)).wrap();
    let control = control.label(label).invalid(error.is_some());
    if height == d::NUMBER {
        return col().w_full().gap(d::HINT)
            .child(row().w_full().items_center().gap(d::GAP).child(title.grow(1.0).a11y_hidden()).child(control.w(d::NUMBER)))
            .children(error.map(|e| status(s, e, true)));
    }
    let label_el = extra.unwrap_or(title);
    let control = if height > d::TARGET {
        let viewport = col().w_full().h(height - 2.0 * d::PAD).scroll(::rune::ScrollSpec { stick_bottom:false })
            .child(control);
        frame(col().w_full().py(d::PAD).child(viewport), p)
    } else { control };
    field::field(label_el, control, label, field::Props { error, ..Default::default() },
        |e| hint(s, e).color(p.red)).gap(d::HINT).w_full()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn select(s: &State, overlay: &mut Option<El>, key: &'static str, label: &'static str,
    items: Rc<[select::Item]>, chosen: Option<usize>, enabled: bool,
    choose: impl Fn(&mut State, usize, &mut Tx) + Copy + 'static) -> El {
    let t = s.preferences.typography();
    let p = s.preferences.palette();
    let open = s.picker == Some(key);
    let shown = chosen.map_or(if items.is_empty() { "No options available." } else { "Custom endpoint" }, |n| items[n].label.as_str());
    let sample = |n: usize| (key == "preferences-key-colour").then(|| {
        let color = crate::preferences::KeyColor::ALL[n];
        el().size(d::GLYPH, d::GLYPH).fill(theme::swatch(color.lch())).radius(d::GLYPH / 2.0).border(d::RULE, p.line_strong)
    });
    let enabled = enabled && !items.is_empty();
    let arrows = el::icon(&PAIR, d::GLYPH).color(p.ink_2);
    let trigger = line(s, key, label, enabled).label(format!("{label}, {shown}")).children(chosen.and_then(sample))
        .child(t.text(shown).font(d::label(t)).color(p.ink_2).shrink().wrap())
        .child(if open { arrows.key("settings-choice-end") } else { arrows });
    if !enabled { return trigger.role("combobox").disabled(true); }
    let list = "settings-options";
    if open {
        let close = |s: &mut State, _: &mut Tx| s.picker = None;
        let options = items.iter().enumerate().map(|(n, item)| {
            let selected = chosen == Some(n);
            let option = row().key(&item.key).label(&item.label).min_h(d::TARGET).items_center().px(d::EDGE).gap(d::GAP)
                .children(sample(n)).child(t.text(&item.label).font(d::label(t)).grow(1.0))
                .children(selected.then(|| el::icon(&super::composer::CHECK, d::GLYPH).color(p.ink)));
            select::option(feedback(option, p, !item.disabled), item.disabled, selected, move |s, tx| choose(s, n, tx), close)
        });
        let popup = col().key(list).min_w(d::MENU * t.scale).padding(d::MENU_PAD)
            .fill(p.surface).border(d::RULE, p.line).radius(d::MENU_RADIUS)
            .shadow(0.0, d::PAD, p.line.alpha(0.28)).children(options);
        let gap = (d::ROW - d::GLYPH) / 2.0 + d::MENU_PAD;
        *overlay = Some(select::popup(popup, label, key, theme::pop_in(p), close)
            .anchored_fit("settings-choice-end", ::rune::Side::Bottom, ::rune::Align::End, gap));
    }
    select::trigger(feedback(trigger, p, true), list, open, items, chosen, move |s: &mut State, open, _| {
        s.sound(Cue::Press);
        s.picker = open.then_some(key);
    }, choose)
}
