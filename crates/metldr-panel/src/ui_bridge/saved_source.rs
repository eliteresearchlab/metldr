use super::*;
use crate::model::{SourceId, SourceStatus};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UiSourceStatus {
    Empty,
    Checking,
    Current,
    Changed,
    Saved,
    Unavailable,
}

impl UiSourceStatus {
    fn read(source: bool, connected: bool, fresh: bool, status: SourceStatus) -> Self {
        if !connected {
            Self::Unavailable
        } else if !source {
            Self::Empty
        } else if !fresh {
            Self::Checking
        } else {
            match status {
                SourceStatus::Checking => Self::Checking,
                SourceStatus::Current => Self::Current,
                SourceStatus::Changed => Self::Changed,
                SourceStatus::Saved => Self::Saved,
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct State {
    source: Option<SourceId>,
    title: Option<String>,
    url: Option<String>,
    status: UiSourceStatus,
}

impl State {
    fn read(core: &Core) -> Self {
        let view = core.page.view.borrow();
        let source = core
            .ensure_current()
            .is_ok()
            .then_some(view.source.as_ref())
            .flatten();
        let flow = core.flow();
        Self {
            source: source.map(|source| source.id.clone()),
            title: source.map(|source| source.title.clone()),
            url: source.map(|source| source.url.clone()),
            status: UiSourceStatus::read(
                source.is_some(),
                core.ensure_current().is_ok() && flow.is_connected(),
                view.source_epoch == flow.source_epoch(),
                view.source_status,
            ),
        }
    }
}

pub struct UiSourceSnapshot {
    core: Rc<Core>,
    state: State,
}

impl UiSourceSnapshot {
    pub fn source_id(&self) -> Option<String> {
        self.state.source.as_ref().map(ToString::to_string)
    }
    pub fn title(&self) -> Option<String> {
        self.state.title.clone()
    }
    pub fn url(&self) -> Option<String> {
        self.state.url.clone()
    }
    pub fn status(&self) -> UiSourceStatus {
        self.state.status
    }
}

impl UiSourceSnapshot {
    pub(super) fn read_text(&self) -> Result<Option<String>, FlowError> {
        self.core.ensure_current()?;
        let view = self.core.cached()?;
        if view.source.as_ref().map(|source| &source.id) != self.state.source.as_ref() {
            return Err(FlowError::HistoryStale);
        }
        Ok(view.source.as_ref().map(|source| source.text.clone()))
    }
}

pub(super) async fn refresh(core: &Core) -> Result<(), FlowError> {
    let _read = core.begin_read()?;
    core.current(|_| ()).await?;
    Ok(())
}

pub(super) fn subscribe(
    core: &Rc<Core>,
    callback: impl Fn(UiSourceSnapshot) + 'static,
) -> Result<UiSourceSubscription, FlowError> {
    core.ensure_current()?;
    let observer = Rc::new(Observer {
        core: Rc::clone(core),
        callback: Box::new(callback),
        closed: Cell::new(false),
        last: RefCell::new(None),
    });
    {
        let mut list = core.page.source_subscriptions.borrow_mut();
        list.retain(|weak| weak.upgrade().is_some_and(|item| !item.closed.get()));
        if list.len() >= 4 {
            return Err(FlowError::Host("Source listener capacity reached.".into()));
        }
        list.push(Rc::downgrade(&observer));
    }
    observer.emit();
    core.page.refresh_action_source();
    Ok(UiSourceSubscription { observer })
}

pub(super) struct Observer {
    core: Rc<Core>,
    callback: Box<dyn Fn(UiSourceSnapshot)>,
    closed: Cell<bool>,
    last: RefCell<Option<State>>,
}

pub struct UiSourceSubscription {
    observer: Rc<Observer>,
}

impl UiSourceSubscription {
    pub fn close(&self) {
        self.observer.closed.set(true);
    }
}

impl Drop for UiSourceSubscription {
    fn drop(&mut self) {
        self.close();
    }
}

impl Observer {
    fn emit(&self) {
        if self.closed.get() {
            return;
        }
        let state = State::read(&self.core);
        if self.last.borrow().as_ref() == Some(&state) {
            return;
        }
        self.last.replace(Some(state.clone()));
        let snapshot = UiSourceSnapshot {
            core: Rc::clone(&self.core),
            state,
        };
        (self.callback)(snapshot);
    }
}

impl PageSession {
    pub(super) fn has_source_observers(&self) -> bool {
        let mut list = self.source_subscriptions.borrow_mut();
        list.retain(|weak| weak.upgrade().is_some_and(|item| !item.closed.get()));
        !list.is_empty()
    }

    pub(super) fn notify_source(&self) {
        let observers: Vec<_> = self
            .source_subscriptions
            .borrow()
            .iter()
            .filter_map(std::rc::Weak::upgrade)
            .collect();
        for observer in observers {
            observer.emit();
        }
    }
}

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn invalidated_source_never_claims_current() {
        assert!(matches!(
            UiSourceStatus::read(true, true, false, SourceStatus::Current),
            UiSourceStatus::Checking
        ));
        assert!(matches!(
            UiSourceStatus::read(true, false, true, SourceStatus::Current),
            UiSourceStatus::Unavailable
        ));
        assert!(matches!(
            UiSourceStatus::read(false, true, true, SourceStatus::Current),
            UiSourceStatus::Empty
        ));
        assert!(matches!(
            UiSourceStatus::read(true, true, true, SourceStatus::Current),
            UiSourceStatus::Current
        ));
    }
}
