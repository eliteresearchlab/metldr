use super::settings::{Family, Work};
use super::*;
use crate::model::{AgentSettingState, AgentSettingView};
use std::future::Future;

pub struct UiAgentSettings {
    pub(super) page: Rc<PageSession>,
}

impl UiAgentSettings {
    pub(super) fn new(page: Rc<PageSession>) -> Self {
        Self { page }
    }
    pub(super) fn refresh_work(
        &self,
    ) -> Result<impl Future<Output = Result<js_sys::Undefined, FlowError>> + 'static, FlowError>
    {
        let work = Work::begin(Rc::clone(&self.page), Family::Agents, true)?;
        Ok(async move { work.refresh().await })
    }
}

pub struct UiAgentConfiguration {
    page: Rc<PageSession>,
    row: AgentSettingView,
}

impl UiAgentConfiguration {
    pub(super) fn new(page: Rc<PageSession>, row: AgentSettingView) -> Self {
        Self { page, row }
    }

    fn begin(&self) -> Result<Work, FlowError> {
        if !self
            .page
            .view
            .borrow()
            .agent_settings
            .agents
            .iter()
            .any(|row| row.agent == self.row.agent && row.revision == self.row.revision)
        {
            return Err(FlowError::HistoryStale);
        }
        Work::begin(Rc::clone(&self.page), Family::Agents, false)
    }

    pub(super) fn save_work(
        &self,
        profile: crate::model::AgentProfile,
    ) -> Result<impl Future<Output = Result<js_sys::Undefined, FlowError>> + 'static, FlowError>
    {
        if profile.agent() != self.row.agent || !crate::model::valid_agent_profile(&profile) {
            return Err(FlowError::InvalidInput(
                "Agent paths or model settings are invalid or exceed their limits.".into(),
            ));
        }
        let work = self.begin()?;
        let revision = self.row.revision;
        Ok(async move {
            let result = async {
                work.current_flow()
                    .await?
                    .agent_save(revision, profile)
                    .await
            }
            .await;
            work.finish(result)
        })
    }

    pub(super) fn remove_work(
        &self,
    ) -> Result<impl Future<Output = Result<js_sys::Undefined, FlowError>> + 'static, FlowError>
    {
        let work = self.begin()?;
        let agent = self.row.agent;
        let revision = self.row.revision;
        Ok(async move {
            let result = async {
                work.current_flow()
                    .await?
                    .agent_remove(agent, revision)
                    .await
            }
            .await;
            work.finish(result)
        })
    }
}

impl UiAgentConfiguration {
    pub fn state(&self) -> String {
        match self.row.state {
            AgentSettingState::Unmanaged => "unmanaged",
            AgentSettingState::Ready => "ready",
            AgentSettingState::Removed => "removed",
            AgentSettingState::Unavailable => "unavailable",
        }
        .into()
    }
}
