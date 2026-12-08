use crate::{
    Result,
    agent_model::Launch,
    model::{Status, Store},
};

pub(super) fn interrupt(state: &mut Store) -> Result<()> {
    let mut changed = state.interrupt_browser()?;
    for run in &mut state.view.runs {
        if let Some(Launch::Harness { workflow, .. }) = state.launches.get(&run.id) {
            if run.status.terminal() && run.status != Status::Interrupted {
                continue;
            }
            let binding = &mut state
                .harness_workflows
                .get_mut(workflow)
                .ok_or("missing interrupted harness workflow")?
                .binding;
            if run.status == Status::Interrupted
                && matches!(
                    binding,
                    crate::harness_model::Binding::ReleaseUnknown { .. }
                )
            {
                continue;
            }
            run.status = Status::Interrupted;
            run.error = Some("native host restarted; native session ownership is unknown".into());
            binding.block_recovery();
            changed = true;
            continue;
        }
        if run.status.terminal() {
            continue;
        }
        run.status = Status::Interrupted;
        run.error = Some("native host restarted".into());
        changed = true;
    }
    changed |= state.seal_outputs()?;
    if changed {
        state.view.sequence = state
            .view
            .sequence
            .checked_add(1)
            .ok_or("view sequence capacity reached")?;
    }
    Ok(())
}
