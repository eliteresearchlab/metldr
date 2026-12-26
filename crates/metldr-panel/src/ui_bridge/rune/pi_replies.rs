use super::theme::ThemeCaret;
use super::{Core, FlowError, State, Tx, cards};
use crate::model::{PiUiDialog, RunId};
use crate::ui_bridge::pi_ui::{Answer, pi_reply_key, pi_suggestion_key};
use ::rune::{El, TextEdit, col};
use std::collections::{HashMap, HashSet};
use wasm_bindgen_futures::spawn_local;

#[derive(Default)]
pub(super) struct PiReplies {
    edits: HashMap<String, TextEdit>,
    selected: HashMap<String, String>,
    suggestion_open: bool,
}

fn edit_key(run: &RunId, request: &RunId) -> String {
    serde_json::to_string(&(run.as_str(), request.as_str())).expect("string key")
}

pub(super) fn sync(state: &mut State) {
    let Some(core) = state.core().cloned() else {
        state.pi_replies = PiReplies::default();
        return;
    };
    let (ui, _, _, _, _) = core.rune_pi_snapshot();
    let mut active = HashSet::new();
    if let Some(ui) = ui {
        for pending in ui.pending {
            let key = edit_key(&ui.run, &pending.request);
            if matches!(&pending.dialog, PiUiDialog::Select { .. }) {
                active.insert(key.clone());
            }
            let prefill = match pending.dialog {
                PiUiDialog::Input { .. } => Some(String::new()),
                PiUiDialog::Editor { prefill, .. } => Some(prefill.unwrap_or_default()),
                _ => None,
            };
            if let Some(prefill) = prefill {
                active.insert(key.clone());
                state.pi_replies.edits.entry(key).or_insert_with(|| {
                    let mut edit = TextEdit::default();
                    edit.replace_text(prefill);
                    edit
                });
            }
        }
    }
    state.pi_replies.edits.retain(|key, _| active.contains(key));
    state
        .pi_replies
        .selected
        .retain(|key, _| active.contains(key));
}

fn button(
    p: &super::preferences::Palette,
    typography: super::preferences::Typography,
    label: String,
    key: String,
    enabled: bool,
    primary: bool,
    handler: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    sounding(cards::pill(p, typography, label, key, enabled, primary), typography, enabled, handler)
}

fn sounding(el: El, typography: super::preferences::Typography, enabled: bool, handler: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    cards::press(el, typography, enabled, move |state: &mut State, tx| {
        state.sound(crate::interaction_audio::Cue::Press);
        handler(state, tx)
    })
}

fn reply(state: &State, run: RunId, request: RunId, answer: Answer, tx: &mut Tx) {
    let Some(core) = state.core().cloned() else {
        return;
    };
    let Some(updates) = state.updates.clone() else {
        return;
    };
    match core.rune_pi_reply(run, request, answer, tx) {
        Ok(work) => spawn_local(async move {
            updates.finish(work.await);
        }),
        Err(error) => state.fail(error),
    }
}

fn action(
    p: &super::preferences::Palette,
    typography: super::preferences::Typography,
    run: &RunId,
    request: &RunId,
    answer: Answer,
    label: &str,
    enabled: bool,
) -> El {
    let key = pi_reply_key(run, request, &answer);
    let primary = !matches!(answer, Answer::Cancel | Answer::Confirm(false));
    let run = run.clone();
    let request = request.clone();
    button(p, typography, label.into(), key, enabled, primary, move |state, tx| {
        let answer = match &answer {
            Answer::Select(value) => Answer::Select(value.clone()),
            Answer::Confirm(value) => Answer::Confirm(*value),
            Answer::Cancel => Answer::Cancel,
            Answer::Text(_) => return,
        };
        reply(state, run.clone(), request.clone(), answer, tx);
    })
}

pub(super) fn view(state: &State, core: &Core) -> Vec<El> {
    let typography = state.preferences.typography();
    let palette = state.preferences.palette();
    let (ui, enabled, suggestion_enabled, notice, workflow) = core.rune_pi_snapshot();
    let mut result = Vec::new();
    if let Some(notice) = notice {
        result.push(typography.text(notice).wrap());
    }
    let Some(ui) = ui else { return result };
    if let Some(title) = &ui.title {
        result.push(typography.text(crate::display::plain(title)).wrap());
    }
    for status in &ui.statuses {
        if let Some(value) = &status.text {
            result.push(typography.text(crate::display::plain(value)).wrap());
        }
    }
    for widget in ui
        .widgets
        .iter()
        .filter(|widget| widget.placement == "aboveEditor")
    {
        if let Some(lines) = &widget.lines {
            for line in lines {
                result.push(typography.text(crate::display::plain(line)).wrap());
            }
        }
    }
    for notice in &ui.notices {
        result.push(
            typography
                .text(format!(
                    "{}: {}",
                    crate::display::plain(&notice.level),
                    crate::display::plain(&notice.message)
                ))
                .wrap(),
        );
    }
    if ui.notices_omitted > 0 {
        result.push(
            typography
                .text(format!("{} earlier notices omitted", ui.notices_omitted))
                .wrap(),
        );
    }
    for pending in &ui.pending {
        let request = &pending.request;
        let title = match &pending.dialog {
            PiUiDialog::Select { title, .. }
            | PiUiDialog::Confirm { title, .. }
            | PiUiDialog::Input { title, .. }
            | PiUiDialog::Editor { title, .. } => crate::display::plain(title),
        };
        let title = if title.trim().is_empty() {
            "Pi request".to_owned()
        } else {
            title
        };
        let mut panel = super::theme::card(palette).child(cards::note(palette, typography, "Pi asks"));
        let cancel = action(palette, typography, &ui.run, request, Answer::Cancel, "Cancel", enabled).label(format!("Cancel {title}"));
        match &pending.dialog {
            PiUiDialog::Select { options, .. } => {
                panel = panel.child(cards::title(typography, title.clone()));
                let entry = edit_key(&ui.run, request);
                let selected = state.pi_replies.selected.get(&entry);
                let mut seen = HashSet::new();
                for (index, option) in options.iter().enumerate() {
                    if !seen.insert(option) {
                        continue;
                    }
                    let label = crate::display::plain(option);
                    let (text, choice) = if label.trim().is_empty() {
                        let nameless = format!("Option {}", index + 1);
                        (nameless.clone(), nameless)
                    } else {
                        let choice = format!("Option {}: {label}", index + 1);
                        (label, choice)
                    };
                    let label = format!(
                        "{} {choice}",
                        if selected == Some(option) {
                            "Selected:"
                        } else {
                            "Select:"
                        }
                    );
                    let key = serde_json::to_string(&(
                        "pi-choice",
                        ui.run.as_str(),
                        request.as_str(),
                        option,
                    ))
                    .expect("string key");
                    let entry = entry.clone();
                    let value = option.clone();
                    panel = panel.child(
                        sounding(
                            cards::option(palette, typography, &text, "", key, selected == Some(option), enabled),
                            typography,
                            enabled,
                            move |state, _| {
                                state.pi_replies.selected.insert(entry.clone(), value.clone());
                            },
                        )
                        .label(format!("{label} for {title}")),
                    );
                }
                let send = match selected {
                    Some(value) => action(palette, typography, &ui.run, request, Answer::Select(value.clone()), "Send", enabled),
                    None => {
                        let key = serde_json::to_string(&("pi-no-choice", ui.run.as_str(), request.as_str())).expect("string key");
                        cards::pill(palette, typography, "Send", key, false, true)
                    }
                };
                panel = panel.child(cards::choices([send.label(format!("Send selection for {title}")), cancel]));
            }
            PiUiDialog::Confirm { message, .. } => {
                let answer = |yes: bool, label: &str| {
                    action(palette, typography, &ui.run, request, Answer::Confirm(yes), label, enabled).label(format!("{label} for {title}"))
                };
                panel = panel
                    .child(cards::title(typography, title.clone()))
                    .child(typography.text(crate::display::plain(message)).wrap())
                    .child(cards::choices([answer(true, "Yes"), answer(false, "No"), cancel]));
            }
            PiUiDialog::Input { placeholder, .. }
            | PiUiDialog::Editor {
                prefill: placeholder,
                ..
            } => {
                let label = title.clone();
                panel = panel.child(cards::title(typography, label.clone()));
                let key = edit_key(&ui.run, request);
                if let Some(edit) = state.pi_replies.edits.get(&key) {
                    let entry = key.clone();
                    let ink = palette.ink;
                    let mut field = ::rune::el::text_input(
                        edit,
                        typography.input(),
                    )
                    .key(format!("pi-input:{key}"))
                    .w_full()
                    .min_h(36.0)
                    .padding(8.0)
                    .radius(8.0)
                    .border(1.0, palette.line)
                    .fill(palette.field)
                    .color(ink)
                    .caret(ink, ink.alpha(0.25))
                    .theme_caret(palette)
                    .label(label)
                    .disabled(!enabled)
                    .on_edit(::rune::edit_access(move |state: &mut State| {
                        state
                            .pi_replies
                            .edits
                            .get_mut(&entry)
                            .expect("synced Pi field")
                    }));
                    if matches!(&pending.dialog, PiUiDialog::Input { .. }) {
                        if let Some(placeholder) = placeholder {
                            field =
                                field.placeholder(crate::display::plain(placeholder), ink);
                        }
                    } else {
                        field = field.min_h(80.0);
                    }
                    panel = panel.child(field);
                }
                let action_key = pi_reply_key(&ui.run, request, &Answer::Text(String::new()));
                let run = ui.run.clone();
                let request = request.clone();
                panel = panel.child(cards::choices([
                    button(
                        palette,
                        typography,
                        "Submit".into(),
                        action_key,
                        enabled,
                        true,
                        move |state, tx| {
                            let key = edit_key(&run, &request);
                            let Some(edit) = state.pi_replies.edits.get(&key) else {
                                return;
                            };
                            if edit.preedit.is_some() {
                                state.fail(FlowError::InvalidInput(
                                    "Finish composing your answer before submitting.".into(),
                                ));
                                return;
                            }
                            let value = edit.text.clone();
                            reply(state, run.clone(), request.clone(), Answer::Text(value), tx);
                        },
                    )
                    .label(format!("Submit for {title}")),
                    cancel,
                ]));
            }
        }
        result.push(panel);
    }
    for widget in ui
        .widgets
        .iter()
        .filter(|widget| widget.placement == "belowEditor")
    {
        if let Some(lines) = &widget.lines {
            for line in lines {
                result.push(typography.text(crate::display::plain(line)).wrap());
            }
        }
    }
    if let Some(editor) = &ui.editor {
        let destination = state.selection.clone();
        if workflow
            .as_deref()
            .is_some_and(|workflow| destination == "pi" || destination == workflow)
        {
            result.push(
                button(
                    palette,
                    typography,
                    "Suggested text".into(),
                    "pi-suggestion-disclosure".into(),
                    true,
                    false,
                    |state, _| {
                        state.pi_replies.suggestion_open = !state.pi_replies.suggestion_open;
                    },
                )
                .expanded(state.pi_replies.suggestion_open),
            );
            if state.pi_replies.suggestion_open {
                result.push(
                    typography
                        .text(crate::display::plain(&editor.text))
                        .wrap(),
                );
            }
            let key = pi_suggestion_key(&ui.run, editor.revision, &destination);
            let run = ui.run.clone();
            let revision = editor.revision;
            result.push(button(
                palette,
                typography,
                if state.draft.text.is_empty() {
                    "Use suggestion"
                } else {
                    "Replace draft"
                }
                .into(),
                key,
                suggestion_enabled,
                true,
                move |state, tx| {
                    if state.selection != destination {
                        return;
                    }
                    if state.draft.preedit.is_some() {
                        state.fail(FlowError::InvalidInput(
                            "Finish composing your draft before replacing it.".into(),
                        ));
                        return;
                    }
                    let Some(core) = state.core().cloned() else {
                        return;
                    };
                    match core.rune_pi_suggestion(&run, revision, &destination, tx) {
                        Ok(value) => {
                            state.replace_draft(value);
                            state.menu = None;
                            tx.focus("rune-composer-field");
                        }
                        Err(error) => state.fail(error),
                    }
                },
            ));
        }
    }
    result
}
