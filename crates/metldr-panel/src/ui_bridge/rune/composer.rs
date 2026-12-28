/*!
 * SVG icon paths adapted from beautiful-ui PromptBar, copyright (c) 2026 Shane Levine.
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */

use super::theme::ThemeCaret;
use super::theme::{Palette, TARGET};
use super::prompts::USAGE;
use super::tasks;
use super::{Menu, Mode, State};
use ::rune::{Cx, El, Icon, Key, KeyEvent, Side, TextStyle, Tx, col, row};

const CONTROL: f32 = 28.0;
const MODEL_WIDTH: f32 = 160.0;
const SIDE: f32 = (TARGET - CONTROL) / 2.0;
// The target starts at the bottom of the field. Take the remaining space from the frame.
const GAP: f32 = 6.0;
const BELOW: f32 = TARGET - CONTROL - GAP;
const BORDER: f32 = 1.0;
// Rune's border takes no layout space. Include it in the inset from the outer curve.
const INSET: f32 = 14.0 + BORDER;
const RADIUS: f32 = 22.0;
/// The most saved prompts the `/` list shows at once.
const COMMANDS: usize = 8;
/// The `/` list's last row. A saved prompt's name holds no space, so none can take it.
const MANAGE: &str = "Saved prompts";

pub(super) const PLUS: Icon = Icon {
    name: "metldr-plus",
    view: 24.0,
    body: "<path d=\"M12 5v14M5 12h14\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\"/>",
};
pub(super) const CHEVRON: Icon = Icon {
    name: "metldr-chevron",
    view: 24.0,
    body: "<path d=\"m6 9 6 6 6-6\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2.4\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
};
const SEND: Icon = Icon {
    name: "metldr-send",
    view: 24.0,
    body: "<path d=\"M12 19V5M5 12l7-7 7 7\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2.4\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
};
const STOP: Icon = Icon {
    name: "metldr-stop",
    view: 24.0,
    body: "<rect x=\"6\" y=\"6\" width=\"12\" height=\"12\" rx=\"2\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\"/>",
};
const MIC: Icon = Icon {
    name: "metldr-mic",
    view: 24.0,
    body: "<path d=\"M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3zM19 10v2a7 7 0 0 1-14 0v-2M12 19v3\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
};
pub(super) const CHECK: Icon = Icon {
    name: "metldr-check",
    view: 24.0,
    body: "<path d=\"M20 6 9 17l-5-5\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2.5\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
};
const PAPERCLIP: Icon = Icon {
    name: "metldr-paperclip",
    view: 24.0,
    body: "<path d=\"m21.4 11.05-9.19 9.19a6 6 0 0 1-8.49-8.49l8.57-8.57A4 4 0 1 1 18 8.84l-8.59 8.57a2 2 0 0 1-2.83-2.83l8.49-8.48\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
};
const TABLE: Icon = Icon {
    name: "metldr-table",
    view: 24.0,
    body: "<path d=\"M4 5h16v14H4zM4 10h16M4 14.5h16M10 5v14\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\" stroke-linejoin=\"round\"/>",
};
const TEACH: Icon = Icon {
    name: "metldr-teach",
    view: 24.0,
    body: "<circle cx=\"12\" cy=\"12\" r=\"8.5\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\"/><circle cx=\"12\" cy=\"12\" r=\"3.5\" fill=\"currentColor\"/>",
};
const GLOBE: Icon = Icon {
    name: "metldr-globe",
    view: 24.0,
    body: "<circle cx=\"12\" cy=\"12\" r=\"10\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\"/><path d=\"M2 12h20M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\"/>",
};
const NEW_TAB: Icon = Icon {
    name: "metldr-new-tab",
    view: 24.0,
    body: r#"<path d="M13 5H5a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7M19 2v6m-3-3h6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

fn palette(state: &State) -> &Palette {
    state.preferences.palette()
}

#[derive(Clone, Copy, Debug)]
struct Token {
    marker: char,
    start: usize,
}

fn token(text: &str) -> Option<Token> {
    let start = text
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(i, ch)| i + ch.len_utf8());
    let marker = text[start..].chars().next()?;
    let query = &text[start + marker.len_utf8()..];
    (matches!(marker, '@' | '/')
        && query
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'))
    .then_some(Token { marker, start })
}

fn page_matches(text: &str) -> bool {
    token(text).is_none_or(|token| token.marker != '/' && names_page(&text[token.start + 1..]))
}

/// Whether a typed `query` finds the current page: "current page" holds it, in any case. The
/// query is matched in place, without a lowercased copy each frame.
fn names_page(query: &str) -> bool {
    const PAGE: &[u8] = b"current page";
    let query = query.as_bytes();
    query.is_empty() || PAGE.windows(query.len()).any(|window| window.eq_ignore_ascii_case(query))
}

fn supports_plan(value: &str) -> bool {
    value == "codex" || value.starts_with("codex:")
}

fn close(state: &mut State, _: &mut Tx) {
    state.sound(crate::interaction_audio::Cue::Release);
    close_menu(state);
}

/// Which of the chat's `questions`, newest first, Up or Down brings back; `None` empties the prompt
/// again. The outer `None` leaves the key to the text: something else was typed, or the caret has
/// another line to go to.
pub(super) fn recalled(questions: &[&str], draft: &str, caret: usize, older: bool) -> Option<Option<usize>> {
    let at = questions.iter().position(|question| *question == draft);
    let edge = if older { &draft[..caret] } else { &draft[caret..] };
    if edge.contains('\n') || (at.is_none() && !draft.is_empty()) {
        return None;
    }
    match (at, older) {
        (None, true) => (!questions.is_empty()).then_some(Some(0)),
        (None, false) => None,
        (Some(at), true) => Some(Some((at + 1).min(questions.len() - 1))),
        (Some(at), false) => Some(at.checked_sub(1)),
    }
}

pub(super) fn enter<S>(
    state: &mut S,
    key: &KeyEvent,
    tx: &mut Tx,
    action: fn(&mut S, &mut Tx),
) -> bool {
    if key.key != Key::Enter {
        return false;
    }
    if !tx.key_repeat() {
        action(state, tx);
    }
    true
}

fn sources(state: &mut State, _: &mut Tx) {
    state.sound(crate::interaction_audio::Cue::Pulse);
    state.source_engaged = false;
    state.menu = if state.menu == Some(Menu::Sources) {
        None
    } else {
        state.check_collection_page();
        Some(Menu::Sources)
    };
}

/// The keys of the model menu's first and last items, in the order the menu shows them.
fn model_ends(state: &State) -> (String, String) {
    let all = state.choices();
    let total = all.len();
    let mut choices: Vec<_> = all.into_iter().filter(|choice| choice.enabled).collect();
    choices.sort_by_key(|choice| choice.short().0);
    let key = |choice: Option<&crate::composer::choices::Choice>| {
        choice.map_or_else(|| "model:setup".to_owned(), |choice| format!("model:{}", choice.value))
    };
    let last = if choices.len() < total { "model:setup".to_owned() } else { key(choices.last()) };
    (key(choices.first()), last)
}

pub(super) fn close_menu(state: &mut State) {
    state.menu = None;
    state.source_engaged = false;
}

pub(super) fn source_menu_owns_enter(state: &State) -> bool {
    state.menu == Some(Menu::Sources)
        && if slash(state).is_some() {
            command_at(state).is_some()
        } else {
            page_matches(&state.draft.text) && !state.capture_disabled()
        }
}

/// What is typed after the `/` the draft ends with.
fn slash(state: &State) -> Option<&str> {
    let token = token(&state.draft.text).filter(|token| token.marker == '/')?;
    Some(&state.draft.text[token.start + 1..])
}

/// The commands the `/` list shows: what the typed name finds, then the way to the saved prompts.
fn commands<'a>(state: &'a State, query: &str) -> Vec<&'a str> {
    let mut found = state.page_tools.prompts.found(query);
    let query = query.to_ascii_lowercase();
    found.extend(state.tasks.list.iter().map(|s| s.current.name.as_str())
        .filter(|name| name.contains(&query) && state.page_tools.prompts.get(name).is_none()));
    found.sort_by_key(|name| (!name.starts_with(&query), *name != query));
    found.truncate(COMMANDS);
    found.push(MANAGE);
    found
}

/// The highlighted command: the first one found, until the arrows move it. A name nothing matches
/// highlights nothing, so Enter sends it as text.
fn command_at(state: &State) -> Option<usize> {
    let rows = commands(state, slash(state)?).len();
    state.page_tools.prompts.at.map(|at| at.min(rows - 1)).or((rows > 1).then_some(0))
}

/// Puts a saved prompt in place of the typed name, or opens what the row names.
fn choose_command(state: &mut State, name: &str, tx: &mut Tx) {
    let start = token(&state.draft.text).map_or(state.draft.text.len(), |token| token.start);
    let mut text = state.draft.text[..start].to_owned();
    let prompt = state.page_tools.prompts.get(name).map(|prompt| prompt.text.clone());
    text.push_str(prompt.as_deref().unwrap_or_default());
    close_menu(state);
    if text.len() > metldr_conversation::MAX_QUESTION_BYTES {
        return state.fail(super::FlowError::Host("This prompt does not fit after what you wrote.".into()));
    }
    state.replace_draft(text);
    match name {
        MANAGE => state.open_prompts(false, tx),
        USAGE => state.open_stats(tx),
        _ if prompt.is_none() => {
            state.dictation.cancel();
            state.tasks.choose(name, tx);
        }
        _ => tx.focus("rune-composer-field"),
    }
}

fn capture(state: &mut State, tx: &mut Tx) {
    if state.capture_disabled() {
        return;
    }
    if let Some(token) = token(&state.draft.text) {
        let retained = state.draft.text[..token.start].to_owned();
        state.draft_changed();
        state.draft.replace_text(retained);
    }
    state.task_tab.enabled = false;
    state.source_engaged = false;
    state.capture(tx);
}

fn control(key: impl Into<String>, p: &Palette) -> El {
    row().key(key).h(TARGET).pt(GAP).pb(BELOW).paint_inside_padding().radius(key_radius(p))
}

/// An icon-only composer key keyed `key`, named and tipped `label`.
fn button(key: &'static str, label: &'static str, icon: &'static Icon, color: ::rune::Color, state: &State) -> El {
    let key_el = control(key, palette(state))
        .w(TARGET)
        .px(SIDE)
        .center()
        .child(::rune::el::icon(icon, 16.0).color(color))
        .role("button")
        .focusable(true);
    super::theme::tip(key_el, key, label, state)
}

/// Keep Stop in the corner even when a running task offers a correction beside it.
pub(super) fn correction(state: &State, cx: &Cx<State>, key: String, enabled: bool) -> El {
    let p = palette(state);
    let typography = state.preferences.typography();
    let label = "Send correction";
    // Reserve the full model label and the four fixed keys before spelling out the action.
    let room = cx.layout_size("rune-composer").map_or(0.0, |[w, _]| w)
        - 2.0 * (INSET - SIDE) - 4.0 * TARGET - MODEL_WIDTH;
    let send = control(key, p).center().fill(p.ink).role("button")
        .focusable(enabled).disabled(!enabled).opacity(if enabled { 1.0 } else { 0.5 });
    if room >= 28.0 + 120.0 * typography.scale {
        let legend = typography.legend(label).font(typography.font(12.5, 500.0)).color(p.page).mx(14.0);
        return send.pt(GAP - 2.0).pb(BELOW - 2.0).radius(16.0).child(legend).label(label);
    }
    let anchor = "rune-correction-icon";
    let face = row().key(anchor).size(CONTROL, CONTROL).center().child(::rune::el::icon(&SEND, 16.0).color(p.page));
    super::theme::tip(send.w(TARGET).px(SIDE).child(face), anchor, label, state)
}

/// The prompt is the sources list's combobox: while the list is open it names it and, once the
/// arrows reach it, the highlighted source, while keyboard focus stays in the prompt.
fn prompt(el: El, state: &State) -> El {
    let active = match command_at(state) {
        Some(at) => Some(format!("rune-command-{at}")),
        None => (state.source_engaged && page_matches(&state.draft.text)).then(|| "rune-current-page".into()),
    };
    metldr_ui::combobox::input(el, "rune-source-menu", state.menu == Some(Menu::Sources), active.as_deref())
}

/// The composer's corner radius on the theme's material.
fn radius(p: &Palette) -> f32 {
    if p.neon() { 3.0 } else if p.retro() { 6.0 } else { RADIUS }
}

/// A key's corner follows the frame's curve; the sharper themes keep their own key corner.
pub(super) fn key_radius(p: &Palette) -> f32 {
    if p.neon() { 2.0 } else if p.retro() { 4.0 } else { RADIUS - INSET }
}

/// The composer's frame on the theme's material: a neon frame's hairline lights while focused,
/// and the others keep a hairline that darkens while focused. It clips what it holds to its
/// corners, so its shadows go on [`lift`].
fn frame(el: El, p: &Palette, focused: bool) -> El {
    let line = match (p.neon(), p.retro(), focused) {
        (true, _, true) => p.accent.alpha(0.7),
        (true, _, false) => p.accent.alpha(0.35),
        (_, true, _) | (_, _, true) => p.line_strong,
        _ => p.line,
    };
    el.border(BORDER, line).radius(radius(p)).clip_rounded(radius(p))
}

/// The composer lifted off the page on an unclipped holder of its shape: a neon one glows while
/// focused, a retro one is stamped on its hard shadow, a flat one takes the reference's card
/// elevation. The frame's own clip would cut its outer shadows off.
fn lift(composer: El, p: &Palette, focused: bool) -> El {
    let holder = col().w_full().radius(radius(p));
    let holder = if p.neon() {
        holder.shadow(0.0, 18.0, p.accent.alpha(if focused { 0.25 } else { 0.0 }))
    } else if p.retro() {
        holder.shadow(4.0, 0.0, p.lip)
    } else {
        super::theme::card_shadow(holder, p)
    };
    holder.child(composer)
}

/// The sound a key makes in the composer: a switch going down (deeper for the space bar,
/// heavier for Enter, Backspace, Delete and Tab), a lighter one coming up, and a held key's
/// repeats only ticking. Shortcuts with a modifier and keys that type nothing stay silent.
fn typed(input: &::rune::PhysicalInput) -> Option<crate::interaction_audio::Cue> {
    use crate::interaction_audio::{Cue, Typed};
    use ::rune::PhysicalKeyCode as Code;
    let ::rune::PhysicalInput::Key { key, mods, pressed, repeat } = *input else { return None };
    if mods.cmd || mods.ctrl || mods.alt || mods.logo {
        return None;
    }
    let kind = match key {
        Code::Space => Typed::Space,
        Code::Enter | Code::NumpadEnter | Code::Backspace | Code::Delete | Code::Tab => Typed::Big,
        Code::KeyA | Code::KeyB | Code::KeyC | Code::KeyD | Code::KeyE | Code::KeyF | Code::KeyG
        | Code::KeyH | Code::KeyI | Code::KeyJ | Code::KeyK | Code::KeyL | Code::KeyM | Code::KeyN
        | Code::KeyO | Code::KeyP | Code::KeyQ | Code::KeyR | Code::KeyS | Code::KeyT | Code::KeyU
        | Code::KeyV | Code::KeyW | Code::KeyX | Code::KeyY | Code::KeyZ | Code::Digit0 | Code::Digit1
        | Code::Digit2 | Code::Digit3 | Code::Digit4 | Code::Digit5 | Code::Digit6 | Code::Digit7
        | Code::Digit8 | Code::Digit9 | Code::Minus | Code::Equal | Code::BracketLeft
        | Code::BracketRight | Code::Backslash | Code::Semicolon | Code::Quote | Code::Backquote
        | Code::Comma | Code::Period | Code::Slash | Code::IntlBackslash => Typed::Key,
        _ => return None,
    };
    Some(match (pressed, repeat) {
        (false, _) => Cue::Type(None),
        (true, true) => Cue::Type(Some(Typed::Repeat)),
        (true, false) => Cue::Type(Some(kind)),
    })
}

/// One 30 px menu row: name, muted tag, then the check.
pub(super) fn menu_row(
    typography: super::preferences::Typography,
    p: &Palette,
    key: String,
    name: String,
    tag: &'static str,
    active: bool,
) -> El {
    row()
        .key(key)
        .w_full()
        .h(30.0)
        .gap(8.0)
        .px(8.0)
        .center_y()
        .radius(6.0)
        .hover(p.hover)
        .focus_highlight(p.hover)
        .child(
            typography
                .legend(name)
                .grow(1.0)
                .font(typography.font(12.5, 500.0))
                .color(p.ink)
                .truncate(),
        )
        .child(
            typography
                .legend(tag)
                .font(typography.font(11.0, 400.0))
                .color(p.ink_3),
        )
        .child(if active {
            ::rune::el::icon(&CHECK, 13.0).color(p.ink)
        } else {
            ::rune::el().size(13.0, 13.0)
        })
}

/// A row of the prompt's list: an icon when it is a source, a name, and what it holds or does.
fn menu_line(
    typography: super::preferences::Typography,
    p: &Palette,
    key: String,
    icon: Option<(&'static Icon, f32)>,
    name: &str,
    said: &str,
    active: bool,
) -> El {
    let label = if said.is_empty() { name.to_owned() } else { format!("{name}, {said}") };
    let icon = icon.map(|(icon, size)| row().size(22.0, 22.0).center().child(::rune::el::icon(icon, size).color(p.ink_2)));
    row()
        .key(key)
        .w_full()
        .h(36.0)
        .gap(10.0)
        .px(8.0)
        .center_y()
        .radius(6.0)
        .fill(if active { p.hover } else { p.surface })
        .hover(p.hover)
        .focus_highlight(p.hover)
        .press(p.line_strong)
        .children(icon)
        .child(typography.legend(name.to_owned()).font(typography.font(12.5, 500.0)).color(p.ink).truncate())
        .child(typography.legend(said.to_owned()).grow(1.0).font(typography.font(12.0, 400.0)).color(p.ink_3).truncate())
        .label(label)
}

fn selection_chip(state: &State) -> Option<El> {
    let (words, cut) = state.gateway()?.selection_preview()?;
    let p = palette(state);
    let typography = state.preferences.typography();
    let notice = "First 1,000 characters only";
    let label = if cut { format!("Remove selection: {words}. {notice}") } else { format!("Remove selection: {words}") };
    let mut excerpt = col().shrink().child(typography.text(words).color(p.ink_2).truncate());
    if cut {
        excerpt = excerpt.child(typography.text(notice).color(p.ink).wrap());
    }
    let chip = row()
        .key("rune-selection")
        .shrink()
        .center_y()
        .min_h(44.0)
        .min_w(44.0)
        .px(10.0)
        .gap(6.0)
        .radius(key_radius(p))
        .fill(p.field)
        .hover(p.hover)
        .press(p.line_strong)
        .press_scale(super::theme::PRESS_SCALE)
        .label(label)
        .child(excerpt)
        .child(::rune::el::icon(&super::conversations::CLOSE, 14.0).color(p.ink_2));
    let chip = metldr_ui::button::button(chip, Default::default(), |state: &mut State, tx| {
        if let Some(gateway) = state.gateway() {
            gateway.remove_selection();
        }
        tx.focus("rune-composer-field");
    });
    Some(row().w_full().child(chip))
}

/// Says that the draft waits for the running answer; a press keeps it here instead.
fn next_chip(state: &State) -> Option<El> {
    let task = matches!(&state.next.as_ref()?.fence, super::NextFence::Task(_));
    let p = palette(state);
    let (said, label) = if task {
        ("Sends after this task", "Sends after this task. Press to keep it here.")
    } else {
        ("Sends after this answer", "Sends after this answer. Press to keep it here.")
    };
    let chip = row()
        .key("rune-next")
        .center_y()
        .min_h(TARGET)
        .px(10.0)
        .gap(6.0)
        .radius(key_radius(p))
        .fill(p.field)
        .hover(p.hover)
        .press(p.line_strong)
        .press_scale(super::theme::PRESS_SCALE)
        .label(label)
        .child(state.preferences.typography().text(said).color(p.ink_2))
        .child(::rune::el::icon(&super::conversations::CLOSE, 14.0).color(p.ink_2));
    let chip = metldr_ui::button::button(chip, Default::default(), |state: &mut State, tx| {
        state.cancel_next();
        tx.focus("rune-composer-field");
    });
    Some(row().w_full().child(chip))
}

pub(super) fn view(state: &State, cx: &Cx<State>, running: bool) -> (El, bool) {
    let correction = if running { super::corrections::control(state, cx) } else { None };
    prompt_box(state, cx, running, state.supports_task_tab(), correction)
}

fn prompt_box(state: &State, cx: &Cx<State>, running: bool, task_tab: bool, correction: Option<El>) -> (El, bool) {
    let selected = state.selected_choice();
    let can_start = state.can_start_with(running, |_| selected.as_ref().is_some_and(|choice| choice.enabled));
    let p = palette(state);
    let typography = state.preferences.typography();
    // The label moves into the text node: a route label built for this frame is never copied again.
    let model_label: std::borrow::Cow<'static, str> = match selected {
        None => match state.gateway() {
            Some(gateway) => gateway.route().into(),
            None => "Choose model".into(),
        },
        Some(choice) if supports_plan(&choice.value) && state.mode == Mode::Plan => {
            format!("Plan mode, {}", choice.label).into()
        }
        Some(choice) => choice.label,
    };
    // A chat that acts without asking says so on its model button.
    let model_label = match state.approval_mode() {
        crate::model::ApprovalMode::Ask => model_label,
        mode => format!("{model_label}, {}", mode.label()).into(),
    };
    let mut field = ::rune::el::text_input(
        &state.draft,
        if p.crafted() {
            TextStyle::new((16.0 * typography.scale).max(16.0), 400.0).mono()
        } else {
            typography.input()
        },
    )
    .key("rune-composer-field")
    .w_full()
    .min_h(68.0)
    .max_h(100.0)
    .padding(8.0)
    .color(p.ink)
    .label("Prompt")
    .placeholder("Write a message…", p.ink_3)
    .caret(p.ink, p.accent.alpha(0.28))
    .theme_caret(p)
    .on_edit(|state: &mut State| &mut state.draft)
    .on_input_change(|state: &mut State, _| {
        state.draft_changed();
        let menu = token(&state.draft.text).map(|_| Menu::Sources);
        if menu.is_some() && state.menu.is_none() {
            state.sound(crate::interaction_audio::Cue::Open);
        }
        state.menu = menu;
        state.source_engaged = false;
        state.page_tools.prompts.at = None;
    })
    .on_physical_input(|state: &mut State, input, _| {
        if let Some(cue) = typed(input) {
            state.sound(cue);
        }
        false
    })
    .on_input_key(|state: &mut State, key, tx| match &key.key {
        Key::Enter if !key.mods.shift && tx.key_repeat() => true,
        Key::Escape if state.menu.is_some() => {
            close(state, tx);
            state.source_engaged = false;
            true
        }
        Key::Escape if state.next.is_some() => {
            state.cancel_next();
            true
        }
        Key::Up | Key::Down if state.menu.is_none() && key.mods == Default::default() => state.recall(key.key == Key::Up),
        Key::Enter | Key::Tab
            if !key.mods.shift && (key.key == Key::Enter || key.mods == Default::default()) && source_menu_owns_enter(state) =>
        {
            match command_at(state).zip(slash(state)) {
                Some((at, query)) => {
                    let name = commands(state, query)[at].to_owned();
                    choose_command(state, &name, tx);
                }
                None => capture(state, tx),
            }
            true
        }
        _ if state.menu == Some(Menu::Sources) && slash(state).is_some() => {
            let Some(metldr_ui::combobox::Action::Move(by)) = metldr_ui::combobox::action(key, true) else { return false };
            let rows = slash(state).map_or(0, |query| commands(state, query).len());
            state.page_tools.prompts.at = metldr_ui::combobox::moved(command_at(state), rows, by);
            true
        }
        _ if matches!(metldr_ui::combobox::action(key, state.menu == Some(Menu::Sources)), Some(metldr_ui::combobox::Action::Move(_)))
            && state.menu == Some(Menu::Sources)
            && token(&state.draft.text).is_some_and(|t| t.marker == '@') =>
        {
            state.source_engaged = true;
            true
        }
        Key::Enter if !key.mods.shift => {
            if !super::corrections::focus(state, tx) {
                state.send(tx);
            }
            true
        }
        _ => false,
    })
    .on_submit(|state: &mut State, tx| {
        if !super::corrections::focus(state, tx) {
            state.send(tx);
        }
    });
    #[cfg(target_arch = "wasm32")]
    {
        field = super::corrections::attach_field(field, state);
    }
    if state.menu == Some(Menu::Sources) {
        field = field.preserve_focus_on_press(true);
    }
    let field = ::rune::auto_grow(prompt(field, state), 1, 5);

    let add = button("rune-source-trigger", "Add attachments and sources", &PLUS, p.ink_2, state)
    .hover(p.hover)
    .press(p.press)
    .press_scale(super::theme::PRESS_SCALE)
    .on_press_tx(sources)
    .on_key(|state: &mut State, key, tx| {
        if matches!(&key.key, Key::Down | Key::Up) {
            state.check_collection_page();
            state.menu = Some(Menu::Sources);
            state.source_engaged = false;
            if page_matches(&state.draft.text) && !state.capture_disabled() {
                tx.focus("rune-current-page");
            } else if state.gateway().is_some() {
                tx.focus("rune-attach-document");
            } else {
                tx.focus("pins-open");
            }
            true
        } else {
            enter(state, key, tx, sources)
        }
    })
    .has_popup("listbox")
    .expanded(state.menu == Some(Menu::Sources));
    let add = if state.menu == Some(Menu::Sources) { add.controls("rune-source-menu") } else { add };
    let new_tab = task_tab.then(|| {
        let on = state.task_tab.enabled;
        let disabled = state.capture_disabled();
        let key = button("rune-task-tab", "Start task in a new tab", &NEW_TAB, if on { p.surface } else { p.ink_2 }, state);
        let key = if on { key.fill(p.ink) } else { key.hover(p.hover) };
        let key = if disabled { key.opacity(0.48) } else { key.press(p.press).press_scale(super::theme::PRESS_SCALE) };
        metldr_ui::toggle::toggle(key, metldr_ui::toggle::Props { disabled }, on, |state: &mut State, on, tx| {
            if state.task_tab.enabled != on {
                state.cancel_next();
            }
            state.task_tab.enabled = on;
            state.sound(crate::interaction_audio::Cue::Latch(on));
            state.menu = None;
            tx.focus("rune-composer-field");
        })
    });
    let model = control("rune-model-trigger", p)
        .center_y()
        .gap(4.0)
        .max_w(MODEL_WIDTH)
        .shrink()
        .min_w(TARGET)
        .child(
            typography
                .legend(model_label.clone())
                .ml(6.0)
                .font(typography.font(12.0, 500.0))
                .color(p.ink_2)
                .truncate(),
        )
        .child(::rune::el::icon(&CHEVRON, 11.0).color(p.ink_3).mr(6.0))
        .hover(p.hover)
        .press(p.line_strong)
        .press_scale(super::theme::PRESS_SCALE)
        .label("Choose model")
        .description(model_label);
    let model = metldr_ui::menu::trigger(
        model,
        "rune-model-menu",
        state.menu == Some(Menu::Models),
        model_ends,
        |state: &mut State, open, _| {
            state.sound(crate::interaction_audio::Cue::Press);
            state.source_engaged = false;
            if open.is_some() && let Some(gateway) = state.gateway() {
                gateway.take_late();
            }
            state.menu = open.map(|_| Menu::Models);
        },
    );
    let recording = state.dictation.recording();
    let dictate = button("rune-dictate", state.dictation.label(), if recording { &STOP } else { &MIC },
        if recording { p.red } else { p.ink_2 }, state)
        .hover(p.hover).press(p.press).press_scale(super::theme::PRESS_SCALE);
    let dictate = metldr_ui::button::button(dictate, Default::default(), super::dictation::press);
    // With a question typed during an answer or task, this place sends it next; Stop keeps its own.
    let dictate = if state.can_wait() && !state.dictation.active() {
        let (key, label) = if state.gateway().is_some() {
            ("rune-send-next", "Send after this answer")
        } else {
            ("rune-send-task", "Send after task")
        };
        button(key, label, &SEND, p.ink_2, state)
            .hover(p.hover)
            .press(p.press)
            .press_scale(super::theme::PRESS_SCALE)
            .on_press_tx(|state: &mut State, tx| state.send(tx))
            .on_key(|state: &mut State, key, tx| enter(state, key, tx, State::send))
    } else {
        dictate
    };
    // Six targets just fit at 320 px. Move only the outer hit edges into the frame padding.
    let edge = if correction.is_some() && task_tab {
        let width = cx.layout_size("rune-composer").map_or(0.0, |[w, _]| w);
        (INSET - (width - 6.0 * TARGET) / 2.0).clamp(SIDE, INSET - 2.0)
    } else {
        SIDE
    };
    let action = if running {
        let stop = button("rune-stop", "Stop", &STOP, p.surface, state)
            .fill(p.ink)
            .press(p.press_solid)
            .press_scale(super::theme::PRESS_SCALE)
            .on_press_tx(|state: &mut State, tx| state.stop(tx))
            .on_key(|state: &mut State, key, tx| enter(state, key, tx, State::stop));
        stop.pl(2.0 * SIDE - edge).pr(edge)
    } else {
        let can_send = can_start && !state.dictation.active() && !state.draft.text.trim().is_empty();
        // A molded or neon send is the primary key, in the accent with its legend in `on_accent`.
        let (ink, fill) = match (can_send, p.crafted()) {
            (true, true) => (p.on_accent, p.accent),
            (true, false) => (p.surface, p.ink),
            (false, _) => (p.ink_2, p.line_strong),
        };
        let mut send = button("rune-send", "Send", &SEND, ink, state).fill(fill).disabled(!can_send);
        // A molded theme's send is its primary key: the key colour on a darker lip of its own.
        if (p.molded() || p.retro()) && can_send {
            send = super::theme::on_lip(send, super::theme::key_lip(p.accent), true);
        } else if p.neon() && can_send {
            // A neon primary key glows in its accent and sounds the deeper down-stroke.
            send = send.shadow(0.0, 14.0, p.accent.alpha(0.5)).on_press_down(|state: &mut State, _| {
                state.sound(crate::interaction_audio::Cue::KeyDown(true))
            });
        }
        if can_send {
            send = send.press(p.press_solid);
            if !p.molded() {
                send = send.press_scale(super::theme::PRESS_SCALE);
            }
            send = send
                .on_press_tx(|state: &mut State, tx| state.send(tx))
                .on_key(|state: &mut State, key, tx| enter(state, key, tx, State::send));
        }
        send
    };
    let composer = frame(col().key("rune-composer").w_full().gap(GAP).padding(INSET).fill(p.surface), p, state.draft.focused)
        .child(
            ::rune::el::el()
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .effect(super::glimm::MARK)
                .effect_data([
                    0.0,
                    if cx.is_reduced_motion() { 1.0 } else { 0.0 },
                    0.0,
                    0.0,
                ]),
        )
        .child(add.pl(edge).pr(2.0 * SIDE - edge).pin(Some(INSET - edge), None, None, Some(INSET - BELOW)))
        .children(selection_chip(state))
        .children(state.gateway().map(|g| g.pictures.pending(state)).unwrap_or_default())
        .children(super::dictation::notice(state))
        .child(field)
        .children(next_chip(state))
        .child(
            row()
                .self_stretch()
                .mx(-edge)
                .mt(-GAP)
                .mb(-BELOW)
                .center_y()
                .child(row().size(TARGET, TARGET))
                .children(new_tab)
                .child(model)
                .child(row().grow(1.0))
                .child(dictate)
                .children(correction)
                .child(action),
        );
    let composer = col().w_full().max_w(super::COLUMN)
        .child(lift(composer, p, state.draft.focused))
        .children(menu(state, running));
    (composer, can_start)
}

fn menu(state: &State, running: bool) -> Option<El> {
    let p = palette(state);
    let typography = state.preferences.typography();
    match state.menu.as_ref()? {
        Menu::Table(..) => None,
        Menu::Sources => {
            let typed = token(&state.draft.text);
            let marker = typed.as_ref().map(|t| t.marker);
            let query = typed.map_or("", |t| &state.draft.text[t.start + 1..]);
            let mut rows = col().key("rune-source-rows").w_full();
            if marker == Some('/') {
                let at = command_at(state);
                for (index, name) in commands(state, query).into_iter().enumerate() {
                    let (title, said) = match name {
                        MANAGE => (MANAGE.to_owned(), "Add, edit or import"),
                        USAGE => ("/usage".to_owned(), "Tokens and time saved"),
                        name => {
                            let hint = state.page_tools.prompts.get(name).map_or("Run task", |prompt| prompt.opening());
                            (format!("/{name}"), hint)
                        }
                    };
                    let row = menu_line(typography, p, format!("rune-command-{index}"), None, &title, said, at == Some(index));
                    let name = name.to_owned();
                    rows = rows.child(metldr_ui::combobox::option(row, false, at == Some(index), move |state: &mut State, tx| {
                        choose_command(state, &name, tx);
                    }));
                }
            } else {
                let show_page = names_page(query);
                if show_page {
                    let page = menu_line(typography, p, "rune-current-page".into(), Some((&GLOBE, 15.0)), "Current page", "Use the page you are viewing", state.source_engaged);
                    rows = rows.child(metldr_ui::combobox::option(page, state.capture_disabled(), state.source_engaged, capture));
                }
                if query.is_empty() {
                    if state.gateway().is_some() {
                        let files = menu_line(typography, p, "rune-attach-document".into(), Some((&PAPERCLIP, 16.0)), "Attach a PDF or picture", "", false).min_h(44.0);
                        rows = rows.child(metldr_ui::combobox::option(files, false, false, State::pick_document));
                    }
                    if marker.is_none() {
                        let pins = menu_line(typography, p, "pins-open".into(), Some((&PAPERCLIP, 16.0)), "Pinned files and folders", "", false).min_h(44.0);
                        rows = rows.child(metldr_ui::combobox::option(pins, !super::pins::available(state), false, super::pins::open));
                        let teach = menu_line(typography, p, "rune-teach".into(), Some((&TEACH, 15.0)), "Teach a task", "", false);
                        rows = rows.child(metldr_ui::combobox::option(teach, running, false, tasks::teach));
                    }
                    if marker.is_none() && !state.draft.text.trim().is_empty() {
                        let save = menu_line(typography, p, "rune-save-prompt".into(), Some((&PLUS, 15.0)), "Save as a prompt", "", false);
                        rows = rows.child(metldr_ui::combobox::option(save, false, false, |state: &mut State, tx| state.open_prompts(true, tx)));
                    } else if state.draft.text.is_empty() && state.updates.as_ref().is_some_and(|u| u.web_page.get()) {
                        let label = "Collect rows from every page";
                        let collect = menu_line(typography, p, "rune-collect-rows".into(), Some((&TABLE, 15.0)), label, "", false);
                        rows = rows.child(metldr_ui::combobox::option(collect, false, false, move |state: &mut State, tx| {
                            close_menu(state);
                            state.replace_draft(label.to_lowercase());
                            tx.focus("rune-composer-field");
                        }));
                    }
                }
                if !show_page {
                    rows = rows.child(
                        typography
                            .text("No matching sources.")
                            .w_full()
                            .padding(8.0)
                            .font(typography.font(12.0, 400.0))
                            .color(p.ink_3)
                            .wrap(),
                    );
                }
            }
            let list = col()
                    .key("rune-source-menu")
                    .w_full()
                    .gap(5.0)
                    .padding(4.0)
                    .fill(p.surface)
                    .border(1.0, p.line)
                    .radius(10.0)
                    .shadow(0.0, 8.0, p.line.alpha(0.28))
                    .child(rows);
            // The prompt keeps focus while the list is open; opened from its trigger, focus sits
            // in the list and returns to the trigger.
            let list = metldr_ui::combobox::list(list, if marker == Some('/') { "Saved prompts" } else { "Sources" }, "rune-composer", Side::Top, "rune-source-trigger", super::theme::pop_in(p), |state: &mut State, _| close_menu(state));
            Some(list.focus_return("rune-source-trigger"))
        }
        Menu::Models => {
            if let Some(gateway) = state.gateway() {
                return Some(gateway_menu(running, gateway, typography, p));
            }
            // Configured routes by section with short names; routes still to set up fold into one
            // row that opens Settings. Full labels stay the accessible names.
            let mut choices = state.choices();
            choices.sort_by_key(|choice| choice.short().0);
            let hidden = choices.iter().filter(|choice| !choice.enabled).count();
            let shown = choices.len() - hidden;
            let mut rows = col().key("rune-model-rows").w_full();
            let mut section = None;
            for choice in choices.into_iter().filter(|choice| choice.enabled) {
                let (heading, name, tag) = choice.short();
                let (name, tag) = (name.to_owned(), tag);
                if section != Some(heading) {
                    section = Some(heading);
                    rows = rows.child(
                        typography
                            .legend(heading.heading())
                            .font(typography.font(11.0, 500.0))
                            .color(p.ink_3)
                            .px(8.0)
                            .pt(6.0)
                            .pb(2.0)
                            .a11y_hidden(),
                    );
                }
                let active = choice.value == state.selection;
                let el = menu_row(typography, p, format!("model:{}", choice.value), name, tag, active)
                    .label(choice.label.clone())
                    .press(p.line_strong);
                let close: metldr_ui::menu::CloseOnSelect<State> = Some(std::rc::Rc::new(close_menu));
                rows = rows.child(metldr_ui::menu::radio_item(el, running, active, close, move |state: &mut State, tx| {
                    if !state.running() {
                        state.select(choice.value.to_string(), tx);
                    }
                }));
            }
            if hidden > 0 {
                let name = if shown == 0 { "Set up a model" } else { "Set up more" };
                rows = rows.child(metldr_ui::menu::item(
                    menu_row(typography, p, "model:setup".into(), name.into(), "", false).label(name).press(p.line_strong),
                    false,
                    |state: &mut State, tx| state.open_settings(tx),
                    close_menu,
                ));
            }
            let mut menu = model_panel(rows, p);
            if supports_plan(&state.selection) {
                let modes = [
                    (Mode::Configured, "Codex configured mode"),
                    (Mode::Plan, "Codex Plan mode"),
                ];
                let mode_rows = modes.into_iter().fold(
                    col().key("rune-mode-rows").w_full(),
                    |rows, (mode, label)| {
                        let disabled = state.capture_disabled();
                        let mode_row = row()
                            .key(label)
                            .w_full()
                            .h(30.0)
                            .px(8.0)
                            .center_y()
                            .radius(6.0)
                            .hover(p.hover)
                            .focus_highlight(p.hover)
                            .child(
                                typography
                                    .legend(label)
                                    .grow(1.0)
                                    .font(typography.font(12.5, 500.0))
                                    .color(p.ink),
                            )
                            .child(if state.mode == mode {
                                ::rune::el::icon(&CHECK, 13.0).color(p.ink)
                            } else {
                                ::rune::el().size(13.0, 13.0)
                            })
                            .label(label)
                            .press(p.line_strong);
                        let close: metldr_ui::menu::CloseOnSelect<State> = Some(std::rc::Rc::new(close_menu));
                        rows.child(metldr_ui::menu::radio_item(mode_row, disabled, state.mode == mode, close, move |state: &mut State, _| {
                            if state.capture_disabled() || !supports_plan(&state.selection) {
                                return;
                            }
                            if state.mode != mode {
                                state.cancel_next();
                            }
                            state.mode = mode;
                            state.draft.focused = true;
                        }))
                    },
                );
                menu = menu.child(mode_rows.role("group").label("Codex mode"));
            }
            // A mode is the chat's setting, so it shows once a chat is connected.
            if state.core().is_some() {
                menu = menu.child(approval_rows(state, typography, p));
            }
            Some(menu)
        }
    }
}

/// The raised list shared by the chat's menus.
pub(super) fn menu_panel(p: &Palette) -> El {
    col()
        .padding(4.0)
        .fill(p.surface)
        .border(1.0, p.line)
        .radius(10.0)
        .shadow(0.0, 8.0, p.line.alpha(0.28))
}

/// The model menu scrolls past 384 px.
fn model_panel(rows: El, p: &Palette) -> El {
    let menu = menu_panel(p)
        .key("rune-model-menu")
        .min_w(176.0)
        .max_w(416.0)
        .max_h(384.0)
        .child(rows)
        .scroll(::rune::ScrollSpec { stick_bottom: false });
    let pop = super::theme::pop_in(p);
    metldr_ui::menu::popup(menu, "Models", "rune-model-trigger", Side::Top, pop, close_menu)
}

/// Without the companion: the ready gateway routes, then a row that opens setup.
fn gateway_menu(
    disabled: bool,
    gateway: &super::gateway::Gateway,
    typography: super::preferences::Typography,
    p: &Palette,
) -> El {
    let row = |key: String, name: &str, active: bool| {
        menu_row(typography, p, key, name.to_owned(), "", active).label(name).press(p.line_strong)
    };
    let mut rows = col().key("rune-model-rows").w_full();
    for (index, choice) in gateway.routes.borrow().iter().enumerate() {
        let active = index == gateway.chosen();
        let item = row(format!("gateway-route:{index}"), &choice.label, active);
        let close: metldr_ui::menu::CloseOnSelect<State> = Some(std::rc::Rc::new(close_menu));
        let choose = move |state: &mut State, _: &mut Tx| state.choose_gateway(index);
        rows = rows.child(metldr_ui::menu::radio_item(item, disabled, active, close, choose));
    }
    let setup = row("gateway-setup".into(), "Set up more", false);
    let open = |state: &mut State, _: &mut Tx| state.open_setup();
    model_panel(rows.child(metldr_ui::menu::item(setup, false, open, close_menu)), p)
}

/// The chat's approval mode as one radio group under the models: Ask, Auto, Full access.
fn approval_rows(state: &State, typography: super::preferences::Typography, p: &Palette) -> El {
    let current = state.approval_mode();
    let heading = typography
        .legend("Approvals")
        .font(typography.font(11.0, 500.0))
        .color(p.ink_3)
        .px(8.0)
        .pt(6.0)
        .pb(2.0)
        .a11y_hidden();
    crate::model::ApprovalMode::ALL.into_iter().fold(
        col().key("rune-approval-rows").w_full().child(heading),
        |rows, mode| {
            let (active, name) = (mode == current, mode.label());
            let key = format!("approval:{name}");
            let row = menu_row(typography, p, key, name.into(), "", active).label(name).press(p.line_strong);
            let close: metldr_ui::menu::CloseOnSelect<State> = Some(std::rc::Rc::new(close_menu));
            let choose = move |state: &mut State, _: &mut Tx| state.set_approval(mode);
            rows.child(metldr_ui::menu::radio_item(row, false, active, close, choose))
        },
    )
    .role("group")
    .label("Approvals")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_source_finds_the_page_in_any_case() {
        for (text, found) in [("@", true), ("@Cur", true), ("ask @PAGE", true), ("@pager", false), ("/page", false), ("no trigger", true)] {
            assert_eq!(page_matches(text), found, "{text}");
        }
    }

    #[test]
    fn replaced_and_restored_drafts_have_distinct_submission_versions() {
        let mut state = State::default();
        state.replace_draft("שלום مرحبا 🦀");
        let presented_version = state.draft_version;
        let presented_text = state.draft.text.clone();
        state.replace_draft("Changed");
        state.replace_draft(presented_text.clone());
        assert_eq!(state.draft.text, presented_text);
        assert_ne!(state.draft_version, presented_version);
        let restored_version = state.draft_version;
        state.clear_draft();
        assert!(state.draft.text.is_empty());
        assert_ne!(state.draft_version, restored_version);
    }

    #[test]
    fn composer_targets_fit_below_the_field_without_overlap() {
        use ::rune::{Env, Runtime};

        fn tree<const RUNNING: bool>(state: &State, cx: &mut Cx<State>) -> El {
            let correction = RUNNING.then(|| correction(state, cx, "correction".into(), true));
            let composer = prompt_box(state, cx, RUNNING, true, correction).0;
            col().w_full().px(26.0).items_center().child(composer)
        }

        for theme in ["light", "dark", "hardware", "gruvbox"] {
            for width in [320.0, 390.0, 434.0, 440.0, 1280.0] {
                let mut model_width = 0.0;
                for running in [false, true] {
                    let mut state = State::default();
                    state.preferences.set_theme(theme);
                    let draw = if running { tree::<true> } else { tree::<false> };
                    let mut rt = Runtime::new(state, draw, (width, 300.0), Env::default());
                    rt.frame(0.0);
                    rt.frame(0.2);
                    let nodes = rt.elements();
                    let rect = |key| nodes.iter().find(|el| el.key.as_deref() == Some(key)).unwrap().rect;
                    let [left, top, w, h] = rect("rune-composer");
                    let [_, field, _, height] = rect("rune-composer-field");
                    assert_eq!(h, 132.0);
                    let face = [left + w - INSET - CONTROL, top + h - INSET - CONTROL, CONTROL, CONTROL];
                    assert!(rt.instances.iter().any(|item| item.rect == face), "{theme} {width} {face:?}");
                    if !running {
                        model_width = rect("rune-model-trigger")[2];
                    } else if width >= 434.0 {
                        assert_eq!(rect("rune-model-trigger")[2], model_width);
                        let [x, y, bw, _] = rect("correction");
                        if width == 1280.0 {
                            assert!(bw > TARGET);
                        } else {
                            assert_eq!(rect("rune-correction-icon"), [x + SIDE, y + GAP, CONTROL, CONTROL]);
                        }
                    }
                    let mut edge = left;
                    let keys = ["rune-source-trigger", "rune-task-tab", "rune-model-trigger", "rune-dictate"];
                    let end = if running { &["correction", "rune-stop"][..] } else { &["rune-send"][..] };
                    for key in keys.into_iter().chain(end.iter().copied()) {
                        let [x, y, bw, bh] = rect(key);
                        assert!(bw >= 44.0 && bh >= 44.0 && x >= edge && x + bw <= left + w
                            && y >= field + height && y + bh <= top + h, "{theme} {width} {key} {:?}", rect(key));
                        edge = x + bw;
                    }
                }
            }
        }
    }

    #[test]
    fn the_actual_composer_preserves_button_tab_order_and_enter_activation() {
        use ::rune::{Env, Mods, Runtime};
        fn tree(state: &State, cx: &mut Cx<State>) -> El {
            view(state, cx, state.running()).0
                .on_key(|state: &mut State, key, tx| super::super::key(state, key, tx))
        }
        let mut rt = Runtime::new(State::default(), tree, (640.0, 300.0), Env::default());
        rt.set_tab_visits_controls(true);
        rt.frame(0.0);
        let send = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("rune-send"))
            .unwrap();
        let [x, y, w, h] = send.rect;
        rt.pointer_down(x + w / 2.0, y + h / 2.0);
        rt.frame(0.0);
        assert_eq!(
            rt.elements()
                .into_iter()
                .find(|e| e.key == send.key)
                .unwrap()
                .press,
            0.0
        );
        rt.pointer_up(x + w / 2.0, y + h / 2.0);
        rt.frame(0.0);
        let focused = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|e| e.focused)
                .and_then(|e| e.key)
        };
        for (key, target) in [
            (Key::Tab, "rune-source-trigger"),
            (Key::Enter, "rune-source-trigger"),
            (Key::Escape, "rune-source-trigger"),
            (Key::Tab, "rune-composer-field"),
            (Key::Tab, "rune-model-trigger"),
            (Key::Enter, "model:"),
            (Key::Escape, "rune-model-trigger"),
            (Key::Tab, "rune-dictate"),
            (Key::Tab, "rune-source-trigger"),
        ] {
            rt.key(KeyEvent {
                key: key.clone(),
                mods: Mods::default(),
            });
            rt.frame(0.0);
            // The model menu opens with focus inside it: its first item, or the menu itself while
            // it has none.
            let at = focused(&rt).unwrap_or_default();
            let inside = at.starts_with("model:") || at == "rune-model-menu";
            assert!(at == target || (target == "model:" && inside), "{at} is not {target}");
            if key == Key::Enter {
                assert!(rt.state.menu.is_some());
            } else if key == Key::Escape {
                assert!(rt.state.menu.is_none());
            }
        }
        for target in [
            "rune-dictate",
            "rune-model-trigger",
            "rune-composer-field",
            "rune-source-trigger",
        ] {
            rt.key(KeyEvent {
                key: Key::Tab,
                mods: Mods {
                    shift: true,
                    ..Default::default()
                },
            });
            rt.frame(0.0);
            assert_eq!(focused(&rt).as_deref(), Some(target));
        }
    }

    #[test]
    fn source_tokens_preserve_unicode_text_and_only_match_a_suffix() {
        for value in ["مرحبا", "🌟", "hi/command", "@page ", "@wrong!"] {
            assert!(token(value).is_none(), "{value}");
        }
        let value = "مرحبا 🌟 @cur";
        let found = token(value).unwrap();
        assert_eq!(found.marker, '@');
        assert_eq!(&value[..found.start], "مرحبا 🌟 ");
        assert_eq!(&value[found.start + 1..], "cur");
        assert_eq!(token("/command").unwrap().marker, '/');
    }
    #[test]
    fn a_menu_can_take_focus_when_it_opens_without_focusing_unavailable_controls() {
        use ::rune::{Env, KeyEvent, Mods, Runtime, TextEdit};
        let focused = |rt: &Runtime<Form>| {
            rt.elements()
                .into_iter()
                .find(|e| e.focused)
                .and_then(|e| e.key)
        };
        struct Form {
            field: TextEdit,
            open: bool,
            pressed: bool,
        }
        fn view(s: &Form, _: &mut Cx<Form>) -> El {
            col()
                .child(
                    ::rune::text_input(&s.field, TextStyle::new(14.0, 400.0))
                        .key("field")
                        .size(200.0, 40.0)
                        .on_edit(|s: &mut Form| &mut s.field)
                        .on_input_key(|s: &mut Form, key, tx| {
                            if key.key != Key::Down {
                                return false;
                            }
                            s.open = true;
                            tx.focus("menu/last");
                            true
                        }),
                )
                .children(s.open.then(|| {
                    col().key("menu").role("menu").focus_group().children([
                        ::rune::el::el()
                            .key("disabled")
                            .size(100.0, 24.0)
                            .focusable(true)
                            .disabled(true),
                        ::rune::el::el()
                            .key("hidden")
                            .size(100.0, 24.0)
                            .focusable(true)
                            .opacity(0.0),
                        ::rune::el::el()
                            .key("inert")
                            .size(100.0, 24.0)
                            .focusable(true)
                            .inert(),
                        ::rune::el::el()
                            .key("last")
                            .size(100.0, 24.0)
                            .focusable(true)
                            .on_press(|s: &mut Form| s.pressed = true),
                    ])
                }))
        }
        let mut edit = TextEdit::default();
        edit.focused = true;
        let mut rt = Runtime::new(
            Form {
                field: edit,
                open: false,
                pressed: false,
            },
            view,
            (300.0, 240.0),
            Env::default(),
        );
        rt.frame(0.0);
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(focused(&rt).as_deref(), Some("last"));
        rt.update_if(|s, _| {
            assert!(s.pressed);
            assert!(!s.field.focused);
            false
        });
        assert!(rt.update_if(|_, tx| {
            tx.focus("field");
            false
        }));
        rt.frame(0.0);
        assert_eq!(focused(&rt).as_deref(), Some("field"));
        for key in ["menu/disabled", "menu/hidden", "menu/inert", "missing"] {
            rt.update_if(|_, tx| {
                tx.focus(key);
                false
            });
            rt.frame(0.0);
            assert_eq!(focused(&rt).as_deref(), Some("field"));
        }
        rt.update_if(|_, tx| {
            tx.focus("menu/last");
            tx.blur();
            false
        });
        rt.frame(0.0);
        assert!(focused(&rt).is_none());
        rt.update_if(|_, tx| {
            tx.blur();
            tx.focus("field");
            false
        });
        rt.frame(0.0);
        assert_eq!(focused(&rt).as_deref(), Some("field"));
    }
}

#[cfg(test)]
mod recall_checks {
    use super::recalled;

    #[test]
    fn up_and_down_walk_the_questions_and_leave_a_typed_draft_alone() {
        let questions = ["newest", "two\nlines", "oldest"];
        let step = |draft: &str, older| recalled(&questions, draft, draft.len(), older);
        assert_eq!([step("", true), step("", false)], [Some(Some(0)), None]);
        assert_eq!([step("newest", true), step("newest", false)], [Some(Some(1)), Some(None)]);
        assert_eq!([step("oldest", true), step("oldest", false)], [Some(Some(2)), Some(Some(1))]);
        assert_eq!([step("my own words", true), step("two\nlines", true)], [None, None]);
        assert_eq!(recalled(&questions, "two\nlines", 0, true), Some(Some(2)));
        assert_eq!(recalled(&[], "", 0, true), None);
    }
}
