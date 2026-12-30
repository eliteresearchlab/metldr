//! The icon each settings row starts with, found by the row's key, so a row needs no extra argument.
//! Shapes follow Lucide (ISC).
use super::{composer, conversations, data_use};
use ::rune::Icon;

pub(super) const DOWNLOAD: Icon = Icon {
    name: "answer-download", view: 16.0,
    body: r#"<path d="M8 2v8m-3.5-3.5L8 10l3.5-3.5M2 10v2a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2v-2" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const KEY: Icon = Icon {
    name: "settings-key", view: 24.0,
    body: r#"<path d="M2.6 17.4a2 2 0 0 0-.6 1.4V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.2a2 2 0 0 0 1.4-.6l.8-.8a6.5 6.5 0 1 0-4-4zM16.5 7.5h.1" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const TERMINAL: Icon = Icon {
    name: "settings-terminal", view: 24.0,
    body: r#"<path d="m4 17 6-6-6-6M12 19h8" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const WINDOW: Icon = Icon {
    name: "settings-window", view: 24.0,
    body: r#"<path d="M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2zM2 9h20M6 6.5h.1M9 6.5h.1" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const LANGUAGES: Icon = Icon {
    name: "settings-languages", view: 24.0,
    body: r#"<path d="m5 8 6 6M4 14l6-6 2-3M2 5h12M7 2h1M22 22l-5-10-5 10M14 18h6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const SLASH: Icon = Icon {
    name: "settings-slash", view: 24.0,
    body: r#"<path d="M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM9.5 16l5-8" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const NOTE: Icon = Icon {
    name: "settings-note", view: 24.0,
    body: r#"<path d="M16 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V8zM15 3v4a2 2 0 0 0 2 2h4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const CONTRAST: Icon = Icon {
    name: "settings-contrast", view: 24.0,
    body: r#"<path d="M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0M12 7.5v9a4.5 4.5 0 0 0 0-9z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const DROP: Icon = Icon {
    name: "settings-drop", view: 24.0,
    body: r#"<path d="M12 22a7 7 0 0 0 7-7c0-2-1-3.9-3-5.5S12.5 5.5 12 3c-.5 2.5-2 4.9-4 6.5S5 13 5 15a7 7 0 0 0 7 7z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const TYPE: Icon = Icon {
    name: "settings-type", view: 24.0,
    body: r#"<path d="M4 7V4h16v3M9 20h6M12 4v16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const SPEAKER: Icon = Icon {
    name: "settings-speaker", view: 24.0,
    body: r#"<path d="M11 4.7 6.4 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h3.4L11 19.3zM16 9a5 5 0 0 1 0 6M19.4 18.4a9 9 0 0 0 0-12.8" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const HELP: Icon = Icon {
    name: "settings-help", view: 24.0,
    body: r#"<path d="M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0M9.3 9.3a2.8 2.8 0 0 1 5.4 1c0 1.8-2.7 2.7-2.7 2.7M12 16.7h.1" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(super) fn of(key: &str) -> Option<&'static Icon> {
    Some(match key {
        "settings-openrouter" | "settings-section-providers" => &KEY,
        "settings-section-agents" => &TERMINAL,
        "settings-desktop-apps" => &WINDOW,
        "settings-offline-models" => &data_use::DRIVE,
        "settings-summaries" => &conversations::SUMMARY,
        "page-tools-popup" => &data_use::BOOK,
        "settings-dictionaries" => &LANGUAGES,
        "settings-section-prompts" => &SLASH,
        "settings-notes" => &NOTE,
        "settings-section-tasks" => &composer::TEACH,
        "preferences-theme" => &CONTRAST,
        "preferences-key-colour" => &DROP,
        "preferences-text-size" => &TYPE,
        "preferences-sound" => &SPEAKER,
        "settings-stats" => &conversations::STATS,
        "page-tools-guide" => &HELP,
        _ => return None,
    })
}
