//! The page summary settings in `chrome.storage.local.summaryPrefs`, and the decision made from
//! them when a page is extracted.

use super::*;
use crate::decide::summary::{self as summary_gate, Prefs};

const KEY: &str = "summaryPrefs";

/// `{action, reason}` for the extracted page: summarize now, ask, wait or skip. `manual` is a
/// summary the reader asked for.
pub(super) async fn summary_gate(page: &Value, manual: bool) -> summary_gate::Decision {
    let stored = read(KEY).await.unwrap_or_default();
    summary_gate::classify(page, &Prefs::from_stored(&stored), manual)
}
