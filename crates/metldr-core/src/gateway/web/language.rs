//! Language detection: py3langid in compact form (99.1% on sentences, 93.6% on four words in
//! the papluca test set), loaded from IndexedDB when already cached or explicitly downloaded.
//! Until it is ready, Chrome's built-in detector answers when its model is already on the device.

use super::*;
use std::cell::Cell;

thread_local! {
    static DETECTOR: RefCell<Option<py3langid::Identifier>> = const { RefCell::new(None) };
    static LOADING: Cell<bool> = const { Cell::new(false) };
    static CHECK_AFTER: Cell<f64> = const { Cell::new(0.0) };
}

pub(super) fn model_stored() {
    CHECK_AFTER.set(0.0);
}

/// Retry a failed local read after a minute, or immediately after installation.
pub(super) fn identify(text: &str) -> Option<String> {
    let found = DETECTOR.with_borrow(|slot| slot.as_ref().map(|d| d.identify(text).language));
    if found.is_none() && js_sys::Date::now() >= CHECK_AFTER.get() && !LOADING.replace(true) {
        CHECK_AFTER.set(js_sys::Date::now() + 60_000.0);
        spawn_local(async {
            if let Some(bytes) = model::stored_pinned(&model::LANGUAGES).await
                && let Ok(detector) = py3langid::Identifier::from_bytes(&bytes, py3langid::Options::default())
            {
                DETECTOR.set(Some(detector));
            }
            LOADING.set(false);
        });
    }
    found
}
