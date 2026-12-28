//! One `metldr` entry in another app's MCP settings. The entry is put into the original text, so
//! comments, order and fields metldr does not know stay as they are, and the result must read
//! back as the old settings plus that one entry.

use crate::Result;
use serde_json::{Value, json};

const NAME: &str = "metldr";

#[derive(Clone, Copy)]
pub(super) enum Format {
    /// Claude Desktop and Cursor: `mcpServers` in JSON.
    Json,
    /// OpenCode: `mcp`, or `mcp.servers` in its newer files, in JSON with comments.
    OpenCode,
    /// Codex: `mcp_servers` in TOML.
    Codex,
}

impl Format {
    pub(super) fn of(app: &str) -> Option<Self> {
        match app {
            "claude_desktop" | "cursor" => Some(Self::Json),
            "opencode_desktop" => Some(Self::OpenCode),
            "codex_app" => Some(Self::Codex),
            _ => None,
        }
    }

    /// What a file that does not exist yet starts from.
    pub(super) fn empty(self) -> &'static str {
        match self {
            Self::Codex => "",
            _ => "{}\n",
        }
    }

    fn entry(self, command: &str, app: &str) -> Value {
        match self {
            Self::Json => json!({"command":command,"args":["mcp","--app",app]}),
            Self::OpenCode => json!({"type":"local","command":[command,"mcp","--app",app]}),
            // A step waits for the reader's answer, longer than the minute Codex allows a tool.
            Self::Codex => json!({"command":command,"args":["mcp","--app",app],"tool_timeout_sec":600}),
        }
    }

    fn parse(self, text: &str) -> Result<Value> {
        let value: Option<Value> = match self {
            Self::Codex => toml_edit::de::from_str(text).ok(),
            _ => serde_json::from_str(&blank(text, true)).ok(),
        };
        value
            .filter(Value::is_object)
            .ok_or_else(|| "Its settings file could not be read, so nothing was changed.".into())
    }

    /// The objects that hold the entry, outermost first.
    fn parents(self, settings: &Value) -> &'static [&'static str] {
        match self {
            Self::Json => &["mcpServers"],
            Self::Codex => &["mcp_servers"],
            // An older file may name a server `servers`; that one has a `type`.
            Self::OpenCode => {
                let servers = &settings["mcp"]["servers"];
                if servers.is_object() && !servers["type"].is_string() {
                    &["mcp", "servers"]
                } else {
                    &["mcp"]
                }
            }
        }
    }

    /// Whether `text` holds the entry metldr wrote for `app`; `None` when it does not parse.
    pub(super) fn holds(self, text: &str, app: &str) -> Option<bool> {
        Some(self.ours(&self.parse(text).ok()?, app))
    }

    fn ours(self, settings: &Value, app: &str) -> bool {
        let entry = &at(settings, self.parents(settings))[NAME];
        let line = if matches!(self, Self::OpenCode) { &entry["command"] } else { &entry["args"] };
        line.as_array().is_some_and(|line| line.ends_with(&[json!("mcp"), json!("--app"), json!(app)]))
    }

    pub(super) fn add(self, text: &str, command: &str, app: &str) -> Result<String> {
        let before = self.parse(text)?;
        let parents = self.parents(&before);
        if !at(&before, parents)[NAME].is_null() {
            return Err("It already has a server named metldr. Remove that one first.".into());
        }
        let entry = self.entry(command, app);
        let mut expected = before;
        let mut parent = &mut expected;
        for key in parents {
            parent = parent
                .as_object_mut()
                .ok_or("Its settings file has an unexpected shape, so nothing was changed.")?
                .entry(*key)
                .or_insert_with(|| json!({}));
        }
        parent
            .as_object_mut()
            .ok_or("Its settings file has an unexpected shape, so nothing was changed.")?
            .insert(NAME.into(), entry.clone());
        let after = match self {
            Self::Codex => {
                let newline = newline(text);
                let gap = match text {
                    "" => String::new(),
                    text if text.ends_with('\n') => newline.into(),
                    _ => newline.repeat(2),
                };
                format!(
                    "{text}{gap}[mcp_servers.{NAME}]{newline}command = {}{newline}args = {}{newline}tool_timeout_sec = {}{newline}",
                    entry["command"], entry["args"], entry["tool_timeout_sec"]
                )
            }
            _ => insert(text, parents, &entry.to_string()),
        };
        self.verified(after, &expected)
    }

    /// `text` without the entry metldr wrote for `app`; `None` when it is not there.
    pub(super) fn remove(self, text: &str, app: &str) -> Result<Option<String>> {
        let mut expected = self.parse(text)?;
        if !self.ours(&expected, app) {
            return Ok(None);
        }
        let parents = self.parents(&expected);
        let mut parent = &mut expected;
        for key in parents {
            parent = &mut parent[*key];
        }
        parent.as_object_mut().ok_or("settings entry has no parent")?.remove(NAME);
        let after = match self {
            Self::Codex => {
                let mut settings: toml_edit::DocumentMut = text.parse()?;
                settings["mcp_servers"]
                    .as_table_like_mut()
                    .ok_or("settings entry has no parent")?
                    .remove(NAME);
                // The table that only held the entry goes with it.
                if settings["mcp_servers"].as_table().is_some_and(|servers| servers.is_implicit() && servers.is_empty())
                    && let Some(root) = expected.as_object_mut()
                {
                    root.remove("mcp_servers");
                }
                settings.to_string()
            }
            _ => take(text, parents).ok_or("settings entry was not found")?,
        };
        self.verified(after, &expected).map(Some)
    }

    fn verified(self, after: String, expected: &Value) -> Result<String> {
        if self.parse(&after).is_ok_and(|after| after == *expected) {
            Ok(after)
        } else {
            Err("Its settings file could not be changed safely, so nothing was changed.".into())
        }
    }
}

fn at<'a>(settings: &'a Value, parents: &[&str]) -> &'a Value {
    parents.iter().fold(settings, |value, key| &value[*key])
}

fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// `text` with its comments, and its trailing commas when asked, turned into spaces. Every other
/// byte keeps its place, so a position found in the result is a position in `text`.
fn blank(text: &str, commas: bool) -> String {
    let mut bytes = text.as_bytes().to_vec();
    let (mut at, mut comma, mut last) = (0, None, 0);
    while at < bytes.len() {
        let end = match (bytes[at], bytes.get(at + 1)) {
            (b'"', _) => string_end(&bytes, at),
            (b'/', Some(b'/')) => bytes[at..].iter().position(|b| *b == b'\n').map_or(bytes.len(), |n| at + n),
            (b'/', Some(b'*')) => match bytes[at + 2..].windows(2).position(|pair| pair == b"*/") {
                Some(length) => at + length + 4,
                None => break,
            },
            _ => at + 1,
        };
        match bytes[at] {
            b'/' if end > at + 1 => {
                bytes[at..end].iter_mut().filter(|b| **b != b'\n').for_each(|b| *b = b' ');
            }
            b' ' | b'\t' | b'\r' | b'\n' => {}
            byte => {
                if matches!(byte, b'}' | b']')
                    && commas
                    && let Some(comma) = comma
                {
                    bytes[comma] = b' ';
                }
                comma = (byte == b',' && !matches!(last, b'{' | b'[' | b',')).then_some(at);
                last = byte;
            }
        }
        at = end;
    }
    String::from_utf8(bytes).unwrap_or_default()
}

/// The position after the string that opens at `at`.
fn string_end(bytes: &[u8], mut at: usize) -> usize {
    at += 1;
    while at < bytes.len() && bytes[at] != b'"' {
        at += if bytes[at] == b'\\' { 2 } else { 1 };
    }
    (at + 1).min(bytes.len())
}

struct Member {
    key: String,
    start: usize,
    value: usize,
    end: usize,
}

/// The members of the object that opens at `open` in valid JSON, and where that object closes.
fn members(json: &str, open: usize) -> (Vec<Member>, usize) {
    let bytes = json.as_bytes();
    let mut found: Vec<Member> = Vec::new();
    let (mut at, mut depth) = (open + 1, 0);
    // The key before its colon, then the start of its value.
    let (mut key, mut value) = (None, None);
    while at < bytes.len() {
        let byte = bytes[at];
        let end = if byte == b'"' { string_end(bytes, at) } else { at + 1 };
        if depth == 0 && matches!(byte, b',' | b'}') {
            if let (Some((start, key)), Some((value, end))) = (key.take(), value.take()) {
                found.push(Member { key, start, value, end });
            }
            if byte == b'}' {
                break;
            }
        } else if depth == 0 && key.is_none() && byte == b'"' {
            key = Some((at, serde_json::from_str(&json[at..end]).unwrap_or_default()));
        } else if !byte.is_ascii_whitespace() && !(depth == 0 && value.is_none() && byte == b':') {
            let (_, to) = value.get_or_insert((at, end));
            *to = end;
            match byte {
                b'{' | b'[' => depth += 1,
                b'}' | b']' => depth -= 1,
                _ => {}
            }
        }
        at = end;
    }
    (found, at)
}

/// The spaces before `at` when nothing else precedes it on its line.
fn indent(text: &str, at: usize) -> Option<&str> {
    let line = &text[text[..at].rfind('\n')? + 1..at];
    line.bytes().all(|b| matches!(b, b' ' | b'\t')).then_some(line)
}

/// Puts the entry first in the object under `parents`, adding the objects that are missing.
fn insert(text: &str, parents: &[&str], entry: &str) -> String {
    let json = blank(text, true);
    let mut open = json.find('{').unwrap_or_default();
    for parent in parents {
        match members(&json, open).0.into_iter().find(|member| member.key == *parent) {
            Some(member) if json.as_bytes()[member.value] == b'{' => open = member.value,
            Some(_) => return String::new(),
            None => return insert(&put(text, &json, open, parent, "{}"), parents, entry),
        }
    }
    put(text, &json, open, NAME, entry)
}

fn put(text: &str, json: &str, open: usize, key: &str, value: &str) -> String {
    let newline = newline(text);
    let (found, close) = members(json, open);
    let member = format!("{}: {value}", json!(key));
    let first = found.first();
    let (at, added) = match first.map(|first| (first.start, indent(text, first.start))) {
        Some((_, Some(indent))) => (open + 1, format!("{newline}{indent}{member},")),
        Some((start, None)) => (start, format!("{member}, ")),
        None => {
            let line = text[..open].rfind('\n').map_or(0, |n| n + 1);
            let outer: String = text[line..].chars().take_while(|c| matches!(c, ' ' | '\t')).collect();
            let root = members(json, json.find('{').unwrap_or_default()).0;
            let step = root.first().and_then(|first| indent(text, first.start)).unwrap_or("  ");
            let tail = if json[open..close].contains('\n') { String::new() } else { format!("{newline}{outer}") };
            (open + 1, format!("{newline}{outer}{step}{member}{tail}"))
        }
    };
    format!("{}{added}{}", &text[..at], &text[at..])
}

/// Takes the entry, its line and one comma out of the object under `parents`.
fn take(text: &str, parents: &[&str]) -> Option<String> {
    let json = blank(text, true);
    let mut open = json.find('{')?;
    for parent in parents {
        open = members(&json, open).0.into_iter().find(|member| member.key == *parent)?.value;
    }
    let found = members(&json, open).0;
    let index = found.iter().position(|member| member.key == NAME)?;
    let Member { start, mut end, .. } = found[index];
    let kept = blank(text, false);
    let follows = end + kept[end..].len() - kept[end..].trim_start().len();
    let mut comma = None;
    if kept[follows..].starts_with(',') {
        end = follows + 1;
        if indent(text, start).is_none() && text[end..].starts_with(' ') {
            end += 1;
        }
    } else if index > 0 {
        comma = Some(found[index - 1].end + kept[found[index - 1].end..start].find(',')?);
    }
    let start = match indent(text, start) {
        Some(indent) => {
            let line = start - indent.len();
            line - if text[..line].ends_with("\r\n") { 2 } else { 1 }
        }
        None => start,
    };
    let head = match comma {
        Some(comma) => format!("{}{}", &text[..comma], &text[comma + 1..start]),
        None => text[..start].to_owned(),
    };
    Some(head + &text[end..])
}

#[cfg(test)]
mod checks {
    use super::*;

    /// Comments, order, unknown fields and line ends survive, and the entry comes out cleanly
    /// after the app changed the file itself.
    #[test]
    fn the_entry_goes_in_and_out_of_every_shape() {
        let files = [
            (Format::Json, "cursor", "{}"),
            (Format::Json, "cursor", "{\n}\n"),
            (Format::Json, "cursor", "{\"mcpServers\":{\"a\":{\"command\":\"x\"}},\"z\":1}"),
            (
                Format::Json,
                "claude_desktop",
                "{\r\n\t\"theme\": \"dark\",\r\n\t\"mcpServers\": {\r\n\t\t\"b\": {\"env\": {\"K\": \"} // ,\"}},\r\n\t\t\"a\": {}\r\n\t}\r\n}\r\n",
            ),
            (
                Format::OpenCode,
                "opencode_desktop",
                "{\n  // mine, {really}\n  \"$schema\": \"https://opencode.ai/config.json\", /* , */\n  \"mcp\": {\n    // the \"docs\" server\n    \"docs\": { \"type\": \"remote\", \"url\": \"u\", }, // keep\n  },\n}\n",
            ),
            (Format::OpenCode, "opencode_desktop", "{\"mcp\": {\"servers\": {\"a\": {\"type\": \"local\"}}}}\n"),
            (Format::Codex, "codex_app", ""),
            (
                Format::Codex,
                "codex_app",
                "# mine\nmodel = \"m\" # best\n\n[mcp_servers.docs]\ncommand = \"d\"\n\n[projects.\"/a b\"]\ntrust_level = \"trusted\"",
            ),
        ];
        for (format, app, text) in files {
            let added = format.add(text, "/opt/me tldr/bin", app).unwrap();
            assert_eq!((format.holds(&added, app), format.holds(text, app)), (Some(true), Some(false)), "{added}");
            assert!(format.add(&added, "/other", app).is_err(), "never replaces an entry");
            let removed = format.remove(&added, app).unwrap().unwrap();
            assert_eq!(format.remove(&removed, app).unwrap(), None);
            if !matches!(format, Format::Codex) && text.contains("mcp") {
                assert_eq!(removed, text, "the whole edit comes out");
            }
        }
        let codex = Format::Codex;
        let added = codex.add("# mine\na = 1\n", "/x", "codex_app").unwrap();
        let changed = format!("{added}\n# trust\n[projects.\"/w\"]\ntrust_level = \"trusted\"\n");
        let removed = codex.remove(&changed, "codex_app").unwrap().unwrap();
        assert!(removed.starts_with("# mine\na = 1\n") && removed.contains("# trust\n[projects.\"/w\"]"), "{removed}");
        assert!(!removed.contains("mcp_servers"), "{removed}");
    }

    #[test]
    fn a_file_that_cannot_be_read_or_has_another_shape_is_refused() {
        for text in ["", "{", "[]", "{\"a\": 1,,}", "{,}", "{\"mcpServers\": []}", "{\"mcpServers\": null}", "{ /* open"] {
            assert!(Format::Json.add(text, "/x", "cursor").is_err(), "{text}");
        }
        for text in ["a =", "mcp_servers = 3", "mcp_servers = { a = {} }", "[mcp_servers.metldr]\ncommand = \"theirs\"\n"] {
            assert!(Format::Codex.add(text, "/x", "codex_app").is_err(), "{text}");
        }
        let theirs = "{\"mcpServers\": {\"metldr\": {\"command\": \"theirs\"}}}";
        assert!(Format::Json.add(theirs, "/x", "cursor").is_err());
        assert_eq!(Format::Json.remove(theirs, "cursor").unwrap(), None);
    }
}
