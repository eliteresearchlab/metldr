//! The chat's approval mode (BR2b-2), chosen by the user and saved with the chat.
//!
//! Ask: the plan and every step ask. Auto: the plan asks; then steps that cannot submit, send,
//! buy, pay or delete on the same origin run without asking. Secret entry, middle clicks and
//! system clipboard shortcuts always ask.
use crate::browser_action::Intent;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ApprovalMode {
    #[default]
    Ask,
    Auto,
    Full,
}

impl ApprovalMode {
    pub(crate) fn byte(self) -> u8 {
        self as u8
    }

    pub(crate) fn from_byte(byte: u8) -> Option<Self> {
        [Self::Ask, Self::Auto, Self::Full].get(usize::from(byte)).copied()
    }

    /// Whether a proposed plan is approved without asking.
    pub(crate) fn approves_plans(self) -> bool {
        self == Self::Full
    }

    /// Whether a step under an approved plan runs without asking.
    pub(crate) fn approves(self, intent: &Intent) -> bool {
        if let Intent::Act { tool, args, elements } = intent
            && (tool == "click" && args["button"] == "middle"
                || tool == "press" && strings(&args["key"]).any(clipboard)
                || elements.iter().any(|element| element.frame_origin.as_deref()
                    .is_some_and(|site| site == "://" || self == Self::Auto)))
        {
            return false;
        }
        match self {
            Self::Ask => false,
            Self::Auto => safe(intent),
            Self::Full => !matches!(intent, Intent::Secret { .. }),
        }
    }
}

/// Words in a target's name that mark a click as one that can submit, send, buy, pay or delete.
const RISKY: [&str; 12] = [
    "submit", "send", "buy", "purchase", "checkout", "order", "pay", "delete", "remove", "confirm",
    "transfer", "publish",
];

/// A step Auto runs without asking: it cannot submit, send, buy, pay or delete.
fn safe(intent: &Intent) -> bool {
    match intent {
        Intent::Navigate { .. } => true,
        Intent::Act { elements, .. }
            if elements.iter().flat_map(|e| &e.option_labels).any(|label| risky(label)) => false,
        Intent::Act { tool, args, elements } => match tool.as_str() {
            "fill" => args["submit"] != true,
            // Typing presses each key: a line break is Enter, and a space presses whatever button
            // has the focus, so text with either needs a field to go to.
            "type" => {
                let text = args["text"].as_str().unwrap_or_default();
                let field = elements.first().is_some_and(|element| FIELDS.contains(&element.role.as_str()));
                args["submit"] != true && !text.contains(['\n', '\r']) && (field || !text.contains(' '))
            }
            "press" => strings(&args["key"]).all(harmless),
            "hover" | "scroll" => true,
            "click" | "drag" | "select" => !elements.iter().any(|element| risky(&element.name))
                && !strings(&args["values"]).any(risky),
            _ => false,
        },
        Intent::Secret { .. } => false,
    }
}

/// The roles of an element that takes text.
const FIELDS: [&str; 4] = ["textbox", "searchbox", "combobox", "spinbutton"];

fn risky(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|word| RISKY.iter().any(|risk| word.eq_ignore_ascii_case(risk)))
}

fn clipboard(combo: &str) -> bool {
    use browse_page::input::{key_definition, parse_combo};
    let Ok((held, key)) = parse_combo(combo, false) else { return false };
    let Some(key) = key_definition(&key) else { return false };
    held.iter().any(|modifier| match modifier.as_str() {
        "Control" | "Meta" => matches!(key.code.as_str(), "KeyC" | "KeyX" | "KeyV" | "Insert"),
        "Shift" => matches!(key.code.as_str(), "Insert" | "Delete"),
        _ => false,
    })
}

/// A key that only moves, selects or dismisses. Every other key can activate the
/// focused control or be a page's own shortcut to send or delete.
fn harmless(key: &str) -> bool {
    let (held, key) = key.rsplit_once('+').unwrap_or(("", key));
    match key {
        "Tab" | "Escape" | "Esc" | "Home" | "End" | "PageUp" | "PageDown" => matches!(held, "" | "Shift"),
        "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight" => !held.contains("Alt") && !held.contains("Meta"),
        "A" | "a" => matches!(held, "Control" | "Meta" | "ControlOrMeta"),
        _ => false,
    }
}

/// One key or choice, or a list of them.
fn strings(key: &serde_json::Value) -> impl Iterator<Item = &str> {
    key.as_str()
        .into_iter()
        .chain(key.as_array().into_iter().flatten().filter_map(|k| k.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_mode_asks_for_what_it_should() {
        let click = |name| Intent::act("click", json!({"ref":"e1"}), &[("e1", "button", name)]);
        let secret = Intent::Secret {
            element: crate::browser_action::element("e2", "textbox", "Password"),
            secret: crate::browser_action::SecretKind::Password,
            reference: "0".repeat(32),
            expires_at_ms: 1,
        };
        let press = |key| Intent::act("press", json!({"key":key}), &[]);
        let middle = Intent::act("click", json!({"ref":"e1","button":"middle"}), &[("e1", "link", "Read")]);
        let mut embedded = click("Apply update");
        let mut opaque = embedded.clone();
        if let Intent::Act { elements, .. } = &mut opaque {
            elements[0].frame_origin = Some("://".into());
        }
        let mut select = Intent::act("select", json!({"ref":"e1","values":"da"}), &[("e1", "combobox", "Action")]);
        assert!(ApprovalMode::Auto.approves(&select));
        if let Intent::Act { elements, .. } = &mut select {
            elements[0].option_labels.push("Delete account".into());
        }
        assert!(!ApprovalMode::Auto.approves(&select));
        if let Intent::Act { elements, .. } = &mut embedded {
            elements[0].frame_origin = Some("https://other.test".into());
        }
        let fill = |submit| {
            let args = json!({"ref":"e3","value":"x","submit":submit});
            Intent::act("fill", args, &[("e3", "textbox", "Search")])
        };
        let typed = |text, role| Intent::act("type", json!({"ref":"e4","text":text}), &[("e4", role, "Search")]);
        let free = [
            click("Apply update"),
            fill(false),
            press(json!("Tab")),
            press(json!(["Control+A", "Shift+ArrowLeft"])),
            typed("two words", "textbox"),
        ];
        for intent in free {
            assert!(!ApprovalMode::Ask.approves(&intent));
            assert!(ApprovalMode::Auto.approves(&intent));
            assert!(ApprovalMode::Full.approves(&intent));
        }
        let mut risky = vec![click("Place order"), click("Delete account"), fill(true), typed("yes\n", "textbox"), typed(" ", "button")];
        risky.push(Intent::act("call_page_tool", json!({"ref":"w123456789abcdef","input":{}}),
            &[("w123456789abcdef", "website tool", "read_only")]));
        risky.push(Intent::act("select", json!({"ref":"e1","values":"Delete account"}), &[("e1", "combobox", "Actions")]));
        // Return and Space press a focused button; a bare letter can be the page's own shortcut.
        risky.extend(["Enter", "Shift+Enter", "Return", "Space", " ", "Backspace", "Delete", "e", "Control+Enter", "Alt+ArrowLeft"].map(|key| press(json!(["Tab", key]))));
        for intent in risky {
            assert!(!ApprovalMode::Auto.approves(&intent), "{intent:?} can submit or delete");
            assert!(ApprovalMode::Full.approves(&intent));
        }
        for mode in [ApprovalMode::Ask, ApprovalMode::Auto, ApprovalMode::Full] {
            assert!(!mode.approves(&middle));
            assert!(!mode.approves(&opaque));
            assert_eq!(mode.approves(&embedded), mode == ApprovalMode::Full);
            for key in ["Control+C", "Cmd+KeyX", "Shift+Insert", "ControlOrMeta+Shift+V"] {
                assert!(!mode.approves(&press(json!(["Tab", key]))));
            }
            assert!(!mode.approves(&secret), "a secret needs its own consent");
            assert_eq!(ApprovalMode::from_byte(mode.byte()), Some(mode));
        }
        assert!(ApprovalMode::Full.approves_plans() && !ApprovalMode::Auto.approves_plans());
    }
}
