use super::settings::{Family, Work};
use super::*;
use crate::model::{ProviderConnectionState, ProviderConnectionView};
use std::future::Future;

pub struct UiProviderSettings {
    pub(super) page: Rc<PageSession>,
}

impl UiProviderSettings {
    pub(super) fn new(page: Rc<PageSession>) -> Self {
        Self { page }
    }
    pub(super) fn refresh_work(
        &self,
    ) -> Result<impl Future<Output = Result<js_sys::Undefined, FlowError>> + 'static, FlowError>
    {
        let work = Work::begin(Rc::clone(&self.page), Family::Providers, true)?;
        Ok(async move { work.refresh().await })
    }
}

impl UiProviderSettings {

    // The generator erases Promise's type argument in exported declarations.
}

pub struct UiProviderConnection {
    page: Rc<PageSession>,
    connection: ProviderConnectionView,
}

impl UiProviderConnection {
    pub(super) fn new(page: Rc<PageSession>, connection: ProviderConnectionView) -> Self {
        Self { page, connection }
    }
    pub(super) fn save_work(
        &self,
        endpoint: String,
        model: String,
        key: crate::model::ProviderKey,
        timeout_secs: Option<u16>,
    ) -> Result<impl Future<Output = Result<js_sys::Undefined, FlowError>> + 'static, FlowError>
    {
        let work = self.begin()?;
        let protocol = self.connection.protocol;
        let revision = self.connection.revision;
        Ok(async move {
            let result = async {
                work.current_flow()
                    .await?
                    .provider_save(protocol, revision, endpoint, model, key, timeout_secs)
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
        let protocol = self.connection.protocol;
        let revision = self.connection.revision;
        Ok(async move {
            let result = async {
                work.current_flow()
                    .await?
                    .provider_remove(protocol, revision)
                    .await
            }
            .await;
            work.finish(result)
        })
    }
}

impl UiProviderConnection {

    pub fn state(&self) -> String {
        match self.connection.state {
            ProviderConnectionState::Unmanaged => "unmanaged",
            ProviderConnectionState::Removed => "removed",
            ProviderConnectionState::Loading => "loading",
            ProviderConnectionState::Ready => "ready",
            ProviderConnectionState::Missing => "missing",
            ProviderConnectionState::Locked => "locked",
            ProviderConnectionState::Corrupt => "corrupt",
            ProviderConnectionState::Unavailable => "unavailable",
        }
        .into()
    }
}

impl UiProviderConnection {
    fn begin(&self) -> Result<Work, FlowError> {
        let current = self.page.view.borrow();
        if !current.provider_settings.connections.iter().any(|row| {
            row.protocol == self.connection.protocol && row.revision == self.connection.revision
        }) {
            return Err(FlowError::HistoryStale);
        }
        Work::begin(Rc::clone(&self.page), Family::Providers, false)
    }
}
