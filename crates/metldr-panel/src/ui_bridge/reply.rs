use super::*;

/// An answer to a request from the agent or the browser. It is sent once: when nobody can tell
/// whether it arrived, it stays `Uncertain` and is never sent again.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum Operation<K> {
    #[default]
    Idle,
    Sending(K),
    Waiting(K),
    Uncertain(K),
}

impl<K> Operation<K> {
    /// A confirmed answer is over once its request is no longer offered.
    pub(super) fn observe(&mut self, offered: impl FnOnce(&K) -> bool) {
        if matches!(self, Self::Waiting(key) if !offered(key)) {
            *self = Self::Idle;
        }
    }
}

impl Core {
    /// Records what the companion said to the answer `key`, and tells the page.
    pub(super) fn settle<K>(
        &self,
        operation: &RefCell<Operation<K>>,
        key: K,
        result: Result<PageView, FlowError>,
    ) -> Result<(), FlowError> {
        let result = result.and_then(|view| self.accept(view)).map(|_| ());
        *operation.borrow_mut() = match result {
            Ok(()) => Operation::Waiting(key),
            Err(_) => Operation::Uncertain(key),
        };
        self.page.notify();
        result
    }
}

#[cfg(test)]
mod checks {
    use super::Operation;

    #[test]
    fn only_a_confirmed_answer_ends_when_its_request_is_gone() {
        for (mut operation, gone, offered) in [
            (Operation::Waiting(1), Operation::Idle, Operation::Waiting(1)),
            (Operation::Sending(1), Operation::Sending(1), Operation::Sending(1)),
            (Operation::Uncertain(1), Operation::Uncertain(1), Operation::Uncertain(1)),
        ] {
            operation.observe(|_| true);
            assert!(operation == offered);
            operation.observe(|_| false);
            assert!(operation == gone);
        }
    }
}
