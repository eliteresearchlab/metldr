use super::{Core, FlowError, State, Tx, cards};
use crate::model::RunId;
use crate::ui_bridge::corrections::{Operation, correction_key, target};
use ::rune::El;
use std::rc::{Rc, Weak};
use wasm_bindgen_futures::spawn_local;
#[cfg(target_arch = "wasm32")]
use {crate::ui_bridge::activation::SubmissionActivation, std::cell::OnceCell};

const RETRY_MESSAGE: &str = "Correction not sent. Press Enter again.";

struct Submitted {
    core: Weak<Core>,
    request: String,
    text: String,
    draft_version: u64,
    clear_from: Option<usize>,
}

fn correction_part(state: &State) -> Option<(&str, Option<usize>)> {
    if let Some(queued) = &state.next
        && matches!(&queued.fence, super::NextFence::Task(_))
    {
        return queued.unsent_part(&state.draft.text);
    }
    Some((state.draft.text.as_str(), None))
}

#[derive(Default)]
pub(super) struct Corrections {
    submitted: Option<Submitted>,
    #[cfg(target_arch = "wasm32")]
    activation: OnceCell<Option<Rc<SubmissionActivation>>>,
}

impl Corrections {
    pub(super) fn pending(&self) -> bool {
        self.submitted.is_some()
    }
}

pub(super) fn sync(state: &mut State) {
    let Some(core) = state.core().cloned() else {
        state.corrections.submitted = None;
        return;
    };
    let Some(submitted) = &state.corrections.submitted else {
        return;
    };
    if !submitted
        .core
        .upgrade()
        .is_some_and(|owner| Rc::ptr_eq(&owner, &core))
    {
        state.corrections.submitted = None;
        return;
    }
    let progress = core.rune_correction_progress();
    match progress {
        Some((request, true, _)) if request == submitted.request => {
            if state.draft_version == submitted.draft_version
                && state.draft.preedit.is_none()
                && state.draft.text == submitted.text
            {
                if let Some(at) = submitted.clear_from {
                    let queued = state.next.as_ref().is_some_and(|queued| {
                        matches!(&queued.fence, super::NextFence::Task(_))
                            && queued.matches(&state.draft.text)
                    });
                    let end = if queued { at } else { at - 1 };
                    let keep = state.draft.text[..end].to_owned();
                    state.replace_draft(keep);
                } else {
                    state.clear_draft();
                }
            }
            state.corrections.submitted = None;
        }
        None => state.corrections.submitted = None,
        _ => {}
    }
}

pub(super) fn submit(
    state: &mut State,
    expected_core: &Rc<Core>,
    run: &RunId,
    draft_version: u64,
    draft: &str,
    tx: &mut Tx,
) -> Result<bool, FlowError> {
    if state.draft_version != draft_version
        || state.draft.preedit.is_some()
        || state.draft.text != draft
        || state.corrections.submitted.is_some()
    {
        return Ok(false);
    }
    let Some(core) = state.core().cloned() else {
        return Ok(false);
    };
    let (current_run, available) = core.rune_correction_offer();
    if !Rc::ptr_eq(&core, expected_core) || !available || current_run.as_ref() != Some(run) {
        return Ok(false);
    }
    let Some(updates) = state.updates.clone() else {
        return Ok(false);
    };
    let Some((part, clear_from)) = correction_part(state) else {
        return Ok(false);
    };
    if !metldr_conversation::valid_question(part) {
        return Ok(false);
    }
    let part = part.to_owned();
    let (request, work) = core.rune_correction(run, draft_version, part, tx)?;
    if updates.presentation.borrow().error.as_deref() == Some(RETRY_MESSAGE) {
        updates.presentation.borrow_mut().error = None;
    }
    state.corrections.submitted = Some(Submitted {
        core: Rc::downgrade(&core),
        request,
        text: draft.to_owned(),
        draft_version,
        clear_from,
    });
    state.menu = None;
    spawn_local(async move {
        updates.finish(work.await);
    });
    state.sound(crate::interaction_audio::Cue::Pulse);
    Ok(true)
}

#[cfg(target_arch = "wasm32")]
pub(super) fn attach_field(field: El, state: &State) -> El {
    let Some(core) = state.core().cloned() else {
        return field;
    };
    let (Some(run), true) = core.rune_correction_offer() else {
        return field;
    };
    let available = correction_part(state).is_some_and(|(text, _)| metldr_conversation::valid_question(text));
    if state.corrections.submitted.is_some()
        || state.draft.preedit.is_some()
        || super::composer::source_menu_owns_enter(state)
        || !available
    {
        return field;
    }
    let Some(activation) = state
        .corrections
        .activation
        .get_or_init(|| SubmissionActivation::new().ok().map(Rc::new))
        .clone()
    else {
        return field;
    };
    let draft = state.draft.text.clone();
    let draft_version = state.draft_version;
    field.on_native_submit(
        correction_key(&run, draft_version),
        move |state: &mut State, event, tx| {
            if activation.require(event.as_ref()).is_err()
                || super::composer::source_menu_owns_enter(state)
            {
                return false;
            }
            matches!(
                submit(state, &core, &run, draft_version, &draft, tx),
                Ok(true)
            )
        },
    )
}

/// A correction requires the original trusted event; keep the draft if it was not admitted.
pub(super) fn focus(state: &State, _: &mut Tx) -> bool {
    let Some(core) = state.core() else {
        return false;
    };
    let (run, available) = core.rune_correction_offer();
    let text = correction_part(state).map(|(text, _)| text);
    if run.is_none()
        || !available
        || state.corrections.submitted.is_some()
        || state.draft.preedit.is_some()
        || !text.is_some_and(metldr_conversation::valid_question)
    {
        return false;
    }
    state.fail(FlowError::InvalidInput(RETRY_MESSAGE.into()));
    true
}

/// Present next to Stop when an active run exposes the correction target.
pub(super) fn control(state: &State, cx: &::rune::Cx<State>) -> Option<El> {
    let core = state.core()?.clone();
    let (run, available) = core.rune_correction_offer();
    let run = run?;
    let draft_version = state.draft_version;
    let enabled = available
        && state.corrections.submitted.is_none()
        && state.draft.preedit.is_none()
        && correction_part(state).is_some_and(|(text, _)| metldr_conversation::valid_question(text));
    let typography = state.preferences.typography();
    let pill = super::composer::correction(state, cx, correction_key(&run, draft_version), enabled);
    if !enabled {
        return Some(pill);
    }
    let draft = state.draft.text.clone();
    Some(cards::press(pill, typography, enabled, move |state: &mut State, tx| {
        if let Err(error) = submit(state, &core, &run, draft_version, &draft, tx) {
            state.fail(error);
        }
    }))
}

pub(super) fn view(state: &State, core: &Core) -> Vec<El> {
    let (palette, typography) = (state.preferences.palette(), state.preferences.typography());
    let mut result = Vec::new();
    if let Some((run, _)) = target(&core.page.view.borrow()) {
        for receipt in &run.corrections.entries {
            let mut entry = super::theme::card(palette)
                .child(cards::note(palette, typography, receipt.state.label()))
                .child(typography.text(receipt.text.text.as_str()).wrap());
            if receipt.text.truncated {
                entry = entry.child(cards::note(palette, typography, "Correction preview truncated"));
            }
            if let Some(detail) = receipt.detail() {
                entry = entry.child(cards::note(palette, typography, detail));
            }
            result.push(entry);
        }
    }
    let operation = core.correction_operation.borrow();
    if matches!(*operation, Operation::Sending(_) | Operation::Waiting(_)) {
        result.push(typography.text("Correction pending").wrap());
    }
    if operation.uncertain() {
        result.push(typography.text("Correction status is unconfirmed.").wrap());
        let pill = cards::pill(palette, typography, "Check correction", "correction-refresh".into(), true, true);
        result.push(cards::choices([cards::press(pill, typography, true, |state: &mut State, _| {
            let (Some(core), Some(updates)) = (state.core().cloned(), state.updates.clone()) else { return };
            state.sound(crate::interaction_audio::Cue::Press);
            spawn_local(async move {
                updates.finish(core.refresh_correction().await);
            });
        })]));
    }
    result
}
