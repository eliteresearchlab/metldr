use super::super::artifacts::{
    ArtifactContent, artifact_refs, eligible, projected_presentation, valid_call, valid_id,
    valid_surface,
};
use super::super::schema::{ARTIFACTS, LAUNCHES, RUNS, Record, encode};
use super::super::{Artifact, Observed};
use super::{Edit, Execution, Selection, record, storage};
use crate::{
    Result,
    agent_model::Launch,
    model::{Run, Status},
};
use metldr_conversation::{
    ArtifactCompletion, ArtifactId, Change, Chart, CompleteSource, GeneratedAnswer, MAX_ARTIFACTS,
    Table,
};
use metldr_history_pages::Counter;

impl Edit<'_> {
    pub(crate) fn accept_table(
        &mut self,
        execution: &Execution,
        run_id: &str,
        call: &str,
        surface_id: &str,
        table: Table,
    ) -> Result<ArtifactId> {
        let result = self.accept_static_inner(
            execution,
            run_id,
            call,
            surface_id,
            ArtifactContent::Table { table },
        );
        self.checked(result)
    }

    pub(crate) fn accept_chart(
        &mut self,
        execution: &Execution,
        run_id: &str,
        call: &str,
        surface_id: &str,
        chart: Chart,
    ) -> Result<ArtifactId> {
        let result = self.accept_static_inner(
            execution,
            run_id,
            call,
            surface_id,
            ArtifactContent::Chart { chart },
        );
        self.checked(result)
    }

    fn accept_static_inner(
        &mut self,
        execution: &Execution,
        run_id: &str,
        call: &str,
        surface_id: &str,
        content: ArtifactContent,
    ) -> Result<ArtifactId> {
        let (run, saved) = self.artifact_call(execution, run_id, call, surface_id)?;
        if let Some(saved) = saved {
            return if saved.value.content == content {
                Ok(saved.value.id)
            } else {
                Err("artifact call identity already has different content".into())
            };
        }
        let change = match &content {
            ArtifactContent::Table { .. } => Change::Artifact,
            ArtifactContent::Chart { .. } => Change::Chart,
            ArtifactContent::Generated { .. } => {
                return Err("generated content requires a streaming artifact".into());
            }
        };
        self.add_artifact(execution, run, call, surface_id, content, change)
    }

    /// The run that may show artifacts, with the one this call already made.
    fn artifact_call(
        &self,
        execution: &Execution,
        run_id: &str,
        call: &str,
        surface_id: &str,
    ) -> Result<(Run, Option<Record<Artifact>>)> {
        valid_call(call)?;
        valid_surface(surface_id)?;
        // Reading the run also checks every artifact it refers to.
        let run = self.run(execution, run_id)?;
        let launch: Record<Launch> =
            record(self.write, LAUNCHES, run_id)?.ok_or("run has no launch")?;
        if launch.conversation != execution.conversation() || !eligible(&launch.value) {
            return Err("artifacts require a Responses text run".into());
        }
        for id in artifact_refs(&run) {
            let saved: Record<Artifact> = record(self.write, ARTIFACTS, id.as_str())?
                .ok_or("run artifact reference is absent")?;
            if saved.value.call == call {
                if saved.value.surface_id != surface_id {
                    return Err("artifact call identity already has different content".into());
                }
                return Ok((run, Some(saved)));
            }
        }
        Ok((run, None))
    }

    fn add_artifact(
        &mut self,
        execution: &Execution,
        mut run: Run,
        call: &str,
        surface_id: &str,
        content: ArtifactContent,
        change: impl FnOnce(ArtifactId) -> Change,
    ) -> Result<ArtifactId> {
        if run.status != Status::Running {
            return Err("new artifacts require a running response".into());
        }
        if artifact_refs(&run).len() == MAX_ARTIFACTS {
            return Err("run artifact reference limit reached".into());
        }
        let id = ArtifactId::new(self.id()?)?;
        let artifact = Record {
            conversation: execution.conversation().to_owned(),
            revision: 1,
            value: Artifact {
                id: id.clone(),
                run: run.id.clone(),
                call: call.to_owned(),
                surface_id: surface_id.to_owned(),
                content,
            },
        };
        storage(|| {
            if self
                .write
                .open_table(ARTIFACTS)?
                .insert(id.as_str(), encode(&artifact)?.as_slice())?
                .is_some()
            {
                return Err("artifact identity already exists".into());
            }
            Ok(())
        })?;
        run.output.change(change(id.clone()))?;
        self.put_run(execution, run)?;
        Ok(id)
    }

    pub(crate) fn preview_generated(
        &mut self,
        execution: &Execution,
        run_id: &str,
        call: &str,
        surface_id: &str,
        source: GeneratedAnswer,
    ) -> Result<ArtifactId> {
        let result = self.generated_inner(execution, run_id, call, surface_id, source, false);
        self.checked(result)
    }

    pub(crate) fn complete_generated(
        &mut self,
        execution: &Execution,
        run_id: &str,
        call: &str,
        surface_id: &str,
        source: CompleteSource,
    ) -> Result<ArtifactId> {
        let result = self.generated_inner(
            execution,
            run_id,
            call,
            surface_id,
            source.into_answer(),
            true,
        );
        self.checked(result)
    }

    fn generated_inner(
        &mut self,
        execution: &Execution,
        run_id: &str,
        call: &str,
        surface_id: &str,
        source: GeneratedAnswer,
        complete: bool,
    ) -> Result<ArtifactId> {
        let (mut run, saved) = self.artifact_call(execution, run_id, call, surface_id)?;
        let Some(mut saved) = saved else {
            if complete {
                return Err("generated artifact has no preview".into());
            }
            let completion = ArtifactCompletion::Streaming;
            let content = ArtifactContent::Generated { source, completion };
            return self.add_artifact(execution, run, call, surface_id, content, |id| {
                Change::Generated {
                    id,
                    revision: 1,
                    completion,
                }
            });
        };
        let ArtifactContent::Generated {
            source: old,
            completion,
        } = &mut saved.value.content
        else {
            return Err("artifact call identity already has different content".into());
        };
        let id = saved.value.id.clone();
        if *completion == ArtifactCompletion::Completed && *old == source {
            return Ok(id);
        }
        if *completion != ArtifactCompletion::Streaming {
            return Err("generated artifact is already complete".into());
        }
        if !source.extends(old) {
            return Err("generated artifact source regressed".into());
        }
        if *old == source && !complete {
            return Ok(id);
        }
        if run.status != Status::Running {
            return Err("generated artifact updates require a running response".into());
        }
        *old = source;
        if complete {
            *completion = ArtifactCompletion::Completed;
        }
        saved.revision = saved
            .revision
            .checked_add(1)
            .ok_or("artifact revision capacity reached")?;
        run.output.change(Change::Generated {
            id: id.clone(),
            revision: saved.revision,
            completion: *completion,
        })?;
        storage(|| {
            self.write
                .open_table(ARTIFACTS)?
                .insert(id.as_str(), encode(&saved)?.as_slice())?;
            Ok(())
        })?;
        self.put_run(execution, run)?;
        Ok(id)
    }

    pub(crate) fn artifact_detail(
        &self,
        scope: &Selection,
        id: &str,
    ) -> Result<Observed<Artifact>> {
        self.checked((|| {
            self.require_selection(scope)?;
            let saved: Record<Artifact> =
                record(self.write, ARTIFACTS, id)?.ok_or("unknown history artifact")?;
            valid_id(&self.profile, id)?;
            if saved.value.id.as_str() != id || saved.conversation != scope.conversation {
                return Err("artifact belongs to a different conversation".into());
            }
            let run = self
                .saved_run(&saved.value.run)?
                .ok_or("artifact run is absent")?;
            let execution = self.current_execution(scope, &saved.value.run)?;
            self.validate_artifacts(&execution, &run.value)?;
            let launch: Record<Launch> = record(self.write, LAUNCHES, &saved.value.run)?
                .ok_or("artifact run launch is absent")?;
            if run.conversation != scope.conversation
                || run.value.id != saved.value.run
                || launch.conversation != scope.conversation
                || !eligible(&launch.value)
                || artifact_refs(&run.value)
                    .iter()
                    .filter(|reference| reference.as_str() == id)
                    .count()
                    != 1
            {
                return Err("artifact is not referenced by its owning run".into());
            }
            valid_call(&saved.value.call)?;
            valid_surface(&saved.value.surface_id)?;
            if projected_presentation(&run.value, id)
                != Some(
                    saved
                        .value
                        .presentation_for_run(saved.revision, run.value.status)?,
                )
            {
                return Err("artifact projection differs from stored revision".into());
            }
            Ok(Observed {
                revision: Counter(saved.revision),
                value: saved.value,
            })
        })())
    }

    pub(super) fn validate_artifacts(&self, execution: &Execution, run: &Run) -> Result<()> {
        self.require_execution(execution, &run.id)?;
        self.validate_artifact_refs(execution, run)
    }

    /// The caller has checked this execution against the run in the same read.
    pub(super) fn validate_artifact_refs(&self, execution: &Execution, run: &Run) -> Result<()> {
        self.checked((|| {
            let refs = artifact_refs(run);
            if refs.is_empty() {
                return Ok(());
            }
            if refs.len() > MAX_ARTIFACTS {
                return Err("run exceeds artifact reference limit".into());
            }
            let saved_run: Record<Run> =
                record(self.write, RUNS, &run.id)?.ok_or("unknown history run")?;
            let launch: Record<Launch> =
                record(self.write, LAUNCHES, &run.id)?.ok_or("run has no launch")?;
            if saved_run.conversation != execution.conversation()
                || saved_run.value.id != run.id
                || launch.conversation != execution.conversation()
                || !eligible(&launch.value)
            {
                return Err("run is not eligible for artifact references".into());
            }
            let mut calls = Vec::with_capacity(refs.len());
            for id in refs {
                valid_id(&self.profile, id.as_str())?;
                let artifact: Record<Artifact> = record(self.write, ARTIFACTS, id.as_str())?
                    .ok_or("run artifact reference is absent")?;
                valid_call(&artifact.value.call)?;
                valid_surface(&artifact.value.surface_id)?;
                if artifact.value.id != id
                    || artifact.value.run != run.id
                    || artifact.conversation != execution.conversation()
                    || artifact
                        .value
                        .presentation_for_run(artifact.revision, run.status)?
                        != projected_presentation(run, id.as_str())
                            .ok_or("run artifact projection is absent")?
                    || calls.contains(&artifact.value.call)
                {
                    return Err("run artifact ownership or call identity differs".into());
                }
                calls.push(artifact.value.call);
            }
            Ok(())
        })())
    }
}
