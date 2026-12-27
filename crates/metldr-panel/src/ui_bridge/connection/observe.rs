use super::*;
use wasm_bindgen_futures::spawn_local;

impl PageSession {
    pub(in crate::ui_bridge) fn install_connection_updates(
        self: &Rc<Self>,
        flow: FlowClient,
        mut views: crate::flow::Views,
    ) {
        let wake = self.connection_waiter.borrow_mut().take();
        if let Some(wake) = wake {
            wake.wake();
        }
        let weak = Rc::downgrade(self);
        spawn_local(async move {
            loop {
                let next = {
                    let mut changed = std::pin::pin!(views.changed());
                    std::future::poll_fn(|context| {
                        let Some(page) = weak.upgrade() else {
                            return Poll::Ready(None);
                        };
                        if !flow.same_connection(&page.flow.borrow()) {
                            return Poll::Ready(None);
                        }
                        page.connection_waiter
                            .replace(Some(context.waker().clone()));
                        drop(page);
                        changed.as_mut().poll(context).map(Some)
                    })
                    .await
                };
                let Some(page) = weak.upgrade() else {
                    break;
                };
                if !flow.same_connection(&page.flow.borrow()) {
                    break;
                }
                match next {
                    Some(Ok(Some(view))) => {
                        if page.update(view, |_| ()).is_err() {
                            break;
                        }
                    }
                    Some(Err(_)) => {
                        page.notify();
                        if flow.is_closed() {
                            break;
                        }
                    }
                    None | Some(Ok(None)) => break,
                }
            }
        });
    }
}

impl Drop for PageSession {
    fn drop(&mut self) {
        if let Some(wake) = self.connection_waiter.get_mut().take() {
            wake.wake();
        }
    }
}
