use super::*;

pub(super) struct Observer {
    core: Rc<Core>,
    callback: Box<dyn Fn(UiPreferenceSnapshot)>,
    closed: Cell<bool>,
    last: Cell<Option<UiPreferenceSnapshot>>,
}

pub struct UiPreferenceSubscription {
    observer: Rc<Observer>,
}

impl UiPreferenceSubscription {
    pub fn close(&self) {
        self.observer.closed.set(true);
    }
}

impl Drop for UiPreferenceSubscription {
    fn drop(&mut self) {
        self.close();
    }
}

impl Observer {
    fn emit(&self) {
        if self.closed.get() || self.core.closed.get() {
            return;
        }
        let snapshot = self.core.snapshot();
        if self.last.get() == Some(snapshot) {
            return;
        }
        self.last.set(Some(snapshot));
        (self.callback)(snapshot);
    }
}

impl UiPreferences {
    pub(crate) fn subscribe(
        &self,
        callback: impl Fn(UiPreferenceSnapshot) + 'static,
    ) -> Result<UiPreferenceSubscription, JsValue> {
        self.core.ensure_open()?;
        let observer = Rc::new(Observer {
            core: Rc::clone(&self.core),
            callback: Box::new(callback),
            closed: Cell::new(false),
            last: Cell::new(None),
        });
        {
            let mut list = self.core.observers.borrow_mut();
            list.retain(|weak| {
                weak.upgrade()
                    .is_some_and(|observer| !observer.closed.get())
            });
            if list.len() >= 4 {
                return Err(err("Preference listener capacity reached."));
            }
            list.push(Rc::downgrade(&observer));
        }
        observer.emit();
        Ok(UiPreferenceSubscription { observer })
    }
}

impl Core {
    pub(super) fn notify(&self) {
        if self.closed.get() {
            return;
        }
        let observers: Vec<_> = {
            let mut list = self.observers.borrow_mut();
            list.retain(|weak| {
                weak.upgrade()
                    .is_some_and(|observer| !observer.closed.get())
            });
            list.iter().filter_map(std::rc::Weak::upgrade).collect()
        };
        for observer in observers {
            observer.emit();
        }
    }
}
