type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[cfg(test)]
const STORE_MAX: usize = 49_152;
/// The page text a run starts with; the agent reads more with its browser tools.
const PAGE_MAX: usize = 8_192;
const CONFIG_MAX: usize = 4_096;
use metldr_history_pages::{MAX_FRAME as FRAME_MAX, WIRE_VERSION};
const STORE_VERSION: u8 = 9;

mod agent;
mod agent_model;
mod agent_owner;
mod agent_settings;
// Connecting an app is called once its calls have a way to the browser.
#[allow(dead_code)]
mod apps;
mod browser_action;
mod browser_io;
mod browser_mcp;
mod browser_owner;
mod browser_worker;
mod claude;
mod codex;
mod codex_input;
mod direct_output;
mod flat_owner;
mod flow;
mod harness_model;
mod harness_owner;
mod history;
mod history_io;
mod https_profile;
mod ledger;
mod model;
mod native;
mod native_correction;
mod native_input_records;
mod native_pending;
mod native_permission;
mod native_records;
mod native_start;
mod opencode;
mod decisions;
mod page_text;
mod pi_ui;
mod presentation;
#[cfg(test)]
mod provider;
mod provider_settings;
mod public_view;
#[cfg(test)]
mod recovery;
mod settings_records;
mod start_replay;
mod store;
mod tool_report;
mod transport;
mod wire;

#[cfg(test)]
mod tests;

pub fn run() -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
    native::run()
}
