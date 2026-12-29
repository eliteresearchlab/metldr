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
