//! Chrome selects a catalog when the extension loads. Resolve each label on first use.
macro_rules! label {
    ($name:ident, $key:literal, $english:literal) => {
        pub(super) fn $name() -> &'static str {
            #[cfg(target_arch = "wasm32")]
            {
                static TEXT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
                TEXT.get_or_init(|| crate::localized($key, "")).as_deref().unwrap_or($english)
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                $english
            }
        }
    };
}

label!(greeting, "chatGreeting", "How can I help?");
label!(placeholder, "chatPlaceholder", "Ask anything");
label!(prompt, "chatPrompt", "Prompt");
label!(summarize, "chatSummarize", "Summarize page");
label!(ready, "chatReady", "Ready");
label!(send, "chatSend", "Send");
label!(stop, "chatStop", "Stop");
label!(new, "chatNew", "New chat");
label!(saved, "chatSaved", "Saved chats");
label!(start, "chatStart", "Start with");
label!(messages, "chatMessages", "Messages");
label!(projects, "chatProjects", "Projects");
label!(stats, "chatStats", "Stats");
label!(settings, "chatSettings", "Settings");
label!(add, "chatAdd", "Add attachments and sources");
label!(choose_model, "chatChooseModel", "Choose model");
label!(dictate, "chatDictate", "Start dictation");
label!(stop_dictation, "chatStopDictation", "Stop dictation");
label!(cancel_dictation, "chatCancelDictation", "Cancel dictation");
label!(actions, "chatActions", "Chat actions");
label!(chats, "chatChats", "Chats");
label!(task_tab, "chatTaskTab", "Start task in a new tab");
label!(close, "chatClose", "Close");
label!(page, "chatPage", "Saved page");
label!(no_page, "chatNoPage", "No saved page");
label!(loading_page, "chatLoadingPage", "Loading saved page");
label!(checking_page, "chatCheckingPage", "Checking page");
label!(current_page, "chatCurrentPage", "Matches current page");
label!(changed_page, "chatChangedPage", "Page has changed");
label!(capture, "chatCapture", "Saved capture");
label!(unavailable_page, "chatUnavailablePage", "Page check unavailable");
label!(show_page, "chatShowPage", "Show saved page");
label!(hide_page, "chatHidePage", "Hide saved page");
label!(search, "useSearchTitle", "Search everything");
label!(unanswered, "chatUnanswered", "Not answered");
label!(loading, "chatLoading", "Loading chat");
label!(waiting, "chatWaiting", "Waiting");
label!(answering, "chatAnswering", "Answering");
label!(summarizing, "chatSummarizing", "Summarizing");
label!(searching, "chatSearching", "Searching all");
label!(busy, "chatBusy", "Busy");
label!(error, "chatError", "Error");
label!(search_short, "chatSearchShort", "Search");
label!(stale, "chatStale", "Out of date");
label!(reload, "chatReload", "The conversation changed. Reload the panel.");
label!(reconnecting, "chatReconnecting", "Reconnecting");
label!(lost, "chatLost", "Connection lost");
label!(uncertain, "chatUncertain", "Needs a check");
label!(check, "chatCheck", "Check saved work before starting again.");
label!(failed, "chatFailed", "Something went wrong");
label!(reading, "chatReading", "Reading current page");
label!(approval, "chatApproval", "Waiting for approval");
label!(running, "chatRunning", "Running");
label!(history, "chatHistory", "Loading history");
label!(untitled_page, "chatUntitledPage", "Untitled page");
label!(loading_capture, "chatLoadingCapture", "Loading captured text");
label!(capture_hint, "chatCaptureHint", "Capture a page to use it in this conversation.");
label!(read_failed, "chatReadFailed", "The saved page could not be read.");
label!(check_page, "chatCheckPage", "Check page");
label!(open_page, "chatOpenPage", "Open page");
label!(page_blocked, "chatPageBlocked", "This page cannot be opened from here.");
label!(open_failed, "chatOpenFailed", "The page could not be opened.");

#[derive(Clone, Copy, PartialEq)]
pub(super) enum ChatStatus {
    Ready,
    Unanswered,
    Loading,
    Waiting,
    Answering,
    Summarizing,
    Searching,
    Stale,
    Reconnecting,
    Lost,
    Uncertain,
    Failed,
    Reading,
    Approval,
    Running,
    History,
}

impl ChatStatus {
    pub(super) fn label(self, compact: bool) -> &'static str {
        match self {
            Self::Answering | Self::Summarizing if compact => busy(),
            Self::Unanswered if compact => error(),
            Self::Searching if compact => search_short(),
            Self::Ready => ready(),
            Self::Unanswered => unanswered(),
            Self::Loading => loading(),
            Self::Waiting => waiting(),
            Self::Answering => answering(),
            Self::Summarizing => summarizing(),
            Self::Searching => searching(),
            Self::Stale => stale(),
            Self::Reconnecting => reconnecting(),
            Self::Lost => lost(),
            Self::Uncertain => uncertain(),
            Self::Failed => failed(),
            Self::Reading => reading(),
            Self::Approval => approval(),
            Self::Running => running(),
            Self::History => history(),
        }
    }
}
