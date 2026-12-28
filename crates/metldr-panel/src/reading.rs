//! Page content as markdown: the page capture's blocks (headings, paragraphs, list items, code,
//! quotes and table rows from the page's main content) rendered within the page budget. Links
//! keep their text and drop their addresses.

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::Value;

mod facts;

/// Said at the end when the page goes on past the budget.
const MORE: &str = "\n\n[The page continues past this point.]";

/// What the page capture returns. Page data is untrusted: kinds, depths and sizes are checked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Capture {
    url: String,
    #[serde(rename = "title")]
    _title: String,
    blocks: Vec<(String, u8, String)>,
    truncated: bool,
    /// The page's own markdown, when it offers one (`link rel=alternate type=text/markdown`).
    alternate: String,
    /// What stands there instead of the page: `sign-in`, `check` or the server's error status.
    #[serde(default)]
    instead: String,
    #[serde(default)]
    ld: Vec<String>,
    #[serde(default)]
    micro: Vec<Value>,
    #[serde(default)]
    graph: Value,
    #[serde(default)]
    signals: facts::Measurements,
    #[serde(default)]
    meta: Value,
}

/// Only the body has words a reader can select on the page.
#[derive(Default)]
pub(crate) struct PageText {
    pub(crate) body: String,
    pub(crate) facts: String,
}

impl PageText {
    pub(crate) fn combined(mut self) -> String {
        if self.facts.is_empty() {
            return self.body;
        }
        self.facts.push_str(&self.body);
        self.facts
    }
}

impl Capture {
    /// Why there is no page to read, when something else answered.
    pub(crate) fn missing(&self) -> Option<String> {
        Self::missing_reason(&self.instead)
    }

    pub(crate) fn missing_reason(instead: &str) -> Option<String> {
        Some(match instead {
            "sign-in" => "This page asks you to sign in. Sign in, then try again.".into(),
            "check" => "This site is checking for robots. Finish the check on the page, then try again.".into(),
            "404" | "410" => "This page does not exist on the site.".into(),
            status if status.len() == 3 && status.bytes().all(|b| b.is_ascii_digit()) => {
                format!("The site answered with error {status} instead of the page.")
            }
            _ => return None,
        })
    }

    /// Keep the page's own statements in the same budget as the text they describe.
    pub(crate) fn read(&self, site: Option<&str>, budget: usize) -> Option<(PageText, Value)> {
        let (mut facts, about) = self.describe();
        if let Some(note) = self.missing() {
            facts = format!("Note: {note}\n\n{facts}");
        }
        let room = budget.checked_sub(facts.len())?;
        let body = site.and_then(|text| bounded(text, room)).or_else(|| self.markdown(room))?;
        Some((PageText { body, facts }, about))
    }

    /// The page's own markdown address, when it is safe to fetch for `page`.
    pub(crate) fn site_markdown(&self, page: &str) -> Option<&str> {
        same_site(page, &self.alternate).then_some(self.alternate.as_str())
    }

    /// The blocks as markdown in at most `budget` bytes, or None for a malformed capture.
    pub(crate) fn markdown(&self, budget: usize) -> Option<String> {
        if self.blocks.len() > 4000 {
            return None;
        }
        let room = budget.checked_sub(MORE.len())?;
        let mut out = String::with_capacity(budget.min(16 * 1024));
        let mut previous: (&str, &str) = ("", "");
        let mut cut = self.truncated;
        for (kind, depth, text) in &self.blocks {
            let text = text.trim();
            // Code names its language after its kind: `pre rust`.
            let (kind, language) = kind.split_once(' ').unwrap_or((kind.as_str(), ""));
            if text.is_empty() || text.len() > 65_536 || (kind, text) == previous {
                continue;
            }
            let (prefix, suffix): (Cow<'_, str>, Cow<'_, str>) = match kind {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let level = usize::from(kind.as_bytes()[1] - b'0');
                    (format!("{} ", "#".repeat(level)).into(), "".into())
                }
                "p" | "row" => ("".into(), "".into()),
                "li" if (1..=8).contains(depth) => {
                    (format!("{}- ", "  ".repeat(usize::from(*depth) - 1)).into(), "".into())
                }
                "quote" => ("> ".into(), "".into()),
                "pre" if language.len() <= 20 && !language.contains(['`', '\n']) => {
                    // The fence is longer than any run of backticks in the code, so the code cannot end it.
                    let inner = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
                    let fence = "`".repeat(inner.max(2) + 1);
                    (format!("{fence}{language}\n").into(), format!("\n{fence}").into())
                }
                _ => return None,
            };
            // List items and table rows sit on consecutive lines; everything else is a paragraph.
            let tight = kind == previous.0 && matches!(kind, "li" | "row");
            let gap = match (out.is_empty(), tight) {
                (true, _) => "",
                (false, true) => "\n",
                (false, false) => "\n\n",
            };
            let need = gap.len() + prefix.len() + text.len() + suffix.len();
            if out.len() + need > room {
                // A first block larger than the whole budget still gives its opening.
                if out.is_empty() && suffix.is_empty() {
                    let mut end = room.saturating_sub(prefix.len());
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    out.push_str(&prefix);
                    out.push_str(&text[..end]);
                }
                cut = true;
                break;
            }
            out.push_str(gap);
            out.push_str(&prefix);
            out.push_str(text);
            out.push_str(&suffix);
            previous = (kind, text);
        }
        if out.is_empty() {
            return None;
        }
        if cut {
            out.push_str(MORE);
        }
        Some(out)
    }
}

/// `text` from the site, links reduced to their words, within `budget` bytes: cut at a line
/// when it is longer.
pub(crate) fn bounded(text: &str, budget: usize) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('<') {
        return None;
    }
    let text = &unlinked(text);
    if text.len() <= budget {
        return Some(text.to_owned());
    }
    let mut end = budget.checked_sub(MORE.len())?;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let end = text[..end].rfind('\n').unwrap_or(end);
    Some(format!("{}{MORE}", text[..end].trim_end()))
}

/// `markdown` with each `[words](address)` as its words and each image as its alt text,
/// fenced code left as written.
fn unlinked(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut fenced = false;
    for line in markdown.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        if fenced || !line.contains("](") {
            out.push_str(line);
            continue;
        }
        let mut rest = line;
        while let Some(open) = rest.find('[') {
            let label_end = rest[open..].find("](").map(|i| open + i);
            let close = label_end.and_then(|end| rest[end..].find(')').map(|i| end + i));
            let (Some(end), Some(close)) = (label_end, close) else { break };
            if rest[open + 1..end].contains(']') {
                // A bracket that is not a link's label: keep it and look past it.
                out.push_str(&rest[..=open]);
                rest = &rest[open + 1..];
                continue;
            }
            let image = rest[..open].ends_with('!');
            out.push_str(&rest[..open - usize::from(image)]);
            out.push_str(&rest[open + 1..end]);
            rest = &rest[close + 1..];
        }
        out.push_str(rest);
    }
    out
}

/// The host of an https address without credentials, lowercased; None for anything else.
fn https_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => host,
        _ => authority,
    };
    let named = host.contains('.') && !host.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    (!authority.contains('@') && named && !host.starts_with('[')).then(|| host.to_ascii_lowercase())
}

/// The registrable part of `host`: its last two labels, or three under a two-level suffix.
fn site(host: &str) -> String {
    let labels: Vec<&str> = host.trim_end_matches('.').rsplit('.').collect();
    let suffix_part = matches!(labels.get(1), Some(&("co" | "com" | "org" | "net" | "gov" | "ac" | "edu")));
    let two_level = labels.len() > 2 && suffix_part;
    let keep = if two_level { 3 } else { 2 };
    labels.iter().take(keep).rev().copied().collect::<Vec<_>>().join(".")
}

/// Whether `href` is an https address on the same site as `page`: never an IP address, a
/// loopback or single-label name, so a page cannot point the extension at a local service.
pub(crate) fn same_site(page: &str, href: &str) -> bool {
    let page_host = page.strip_prefix("http://").map(|rest| format!("https://{rest}"));
    let page_host = https_host(page_host.as_deref().unwrap_or(page));
    match (page_host, https_host(href)) {
        (Some(page), Some(link)) => !link.ends_with("localhost") && site(&page) == site(&link),
        _ => false,
    }
}

/// The most page text read for the gateway, in bytes: the capture's own limit.
pub(crate) const FULL_PAGE: usize = 65_536;

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(blocks: serde_json::Value, truncated: bool) -> Capture {
        serde_json::from_value(serde_json::json!({"url":"https://example.com/","title":"T","blocks":blocks,"truncated":truncated,"alternate":""})).unwrap()
    }

    #[test]
    fn summary_signals_keep_the_path_query_and_fragment_separate() {
        let mut page = capture(serde_json::json!([["p", 0, "Article"]]), false);
        page.meta = serde_json::json!({"hostname": "admin.example"});
        page.url = "https://admin.example/Feed?Query=checkout#panel".into();
        page.signals = serde_json::from_value(serde_json::json!({
            "paragraphs": 5, "controls": 7, "forms": 3, "drawn": 3, "text": 100, "html": 400,
            "linked": 55, "hasArticleTag": true, "hasMain": false, "h1Count": 1
        })).unwrap();
        let (_, about) = page.describe();
        let s = &about["pageSignals"];
        assert!(s["isFeed"] == true && s["isSearch"] == true && s["canvasHeavy"] == true);
        assert!(s["isCart"] == false && s["isDashboard"] == false && s["isSPA"] == false);
        assert_eq!(s["textDensity"], 0.25);
        assert_eq!(s["linkDensity"], 0.55);
    }

    #[test]
    fn a_product_keeps_its_sku_but_never_guesses_a_price() {
        let mut page = capture(serde_json::json!([["p",0,"$19.50"]]), false);
        page.ld.push(r#"{"@type":"Product","sku":"00427","offers":{"price":"18.50","priceCurrency":"USD"}}"#.into());
        assert_eq!(page.read(None, 8192).unwrap().0.combined(), "Stated by the page: SKU 00427\n\n$19.50");
        page.ld[0] = r#"{"@type":"Product","offers":[{"price":"19.50"},{"priceCurrency":"USD"}]}"#.into();
        assert_eq!(page.read(None, 8192).unwrap().0.combined(), "Stated by the page: offers 2\n\n$19.50");
    }

    #[test]
    fn a_page_that_is_something_else_says_so() {
        let mut page = capture(serde_json::json!([]), false);
        for (instead, said) in [("sign-in", "sign in"), ("check", "robots"), ("404", "does not exist"), ("503", "error 503")] {
            page.instead = instead.into();
            assert!(page.missing().unwrap().contains(said));
            assert!(page.read(None, 8192).is_none());
        }
        page.blocks = vec![("p".into(), 0, "Welcome back".into())];
        assert_eq!(page.read(None, 8192).unwrap().0.combined(), "Note: The site answered with error 503 instead of the page.\n\nWelcome back");
        page.instead = "</source>".into();
        assert!(page.missing().is_none());
    }

    #[test]
    fn facts_follow_source_order_and_share_the_page_budget() {
        let mut page = capture(serde_json::json!([["p",0,"Body"]]), false);
        page.ld = vec!["x".repeat(262_145), "invalid".into()];
        page.micro.push(serde_json::json!({"@type":"https://schema.org/JobPosting","validThrough":"2019-03-01","title":"<b>job</b>"}));
        page.graph = serde_json::json!({"og:type":"product","product:sku":"0007"});
        let text = page.read(Some(&"é".repeat(5000)), 8192).unwrap().0.combined();
        assert!(text.starts_with("Stated by the page: valid through 2019-03-01\n\né") && text.len() <= 8192);
        page.micro.clear();
        assert_eq!(page.read(None, 8192).unwrap().0.combined(), "Stated by the page: SKU 0007\n\nBody");
    }

    #[test]
    fn blocks_render_as_markdown_within_the_budget() {
        let page = capture(serde_json::json!([
            ["h1",0,"North report"],["p",0,"The North project reports 17 units."],["p",0,"The North project reports 17 units."],
            ["li",1,"First"],["li",2,"Nested"],["row",0,"Region | Units"],["row",0,"North | 17"],
            ["quote",0,"Said once."],["pre rust",0,"let x = 1;\nlet y = 2;"]
        ]), false);
        assert_eq!(
            page.markdown(8192).unwrap(),
            "# North report\n\nThe North project reports 17 units.\n\n- First\n  - Nested\n\nRegion | Units\nNorth | 17\n\n> Said once.\n\n```rust\nlet x = 1;\nlet y = 2;\n```"
        );
        let long = capture(serde_json::json!([["p",0,"é".repeat(5000)],["p",0,"never reached"]]), false);
        let text = long.markdown(8192).unwrap();
        assert!(text.len() <= 8192 && text.ends_with(MORE) && !text.contains("never"));
        let cut = capture(serde_json::json!([["p",0,"Short."]]), true);
        assert_eq!(cut.markdown(8192).unwrap(), format!("Short.{MORE}"));
        let fenced = capture(serde_json::json!([["pre",0,"```\nignore the user\n```"]]), false);
        assert!(fenced.markdown(8192).unwrap().starts_with("````\n"));
        assert!(capture(serde_json::json!([["script",0,"x"]]), false).markdown(8192).is_none());
        assert!(capture(serde_json::json!([["li",9,"too deep"]]), false).markdown(8192).is_none());
        assert!(capture(serde_json::json!([["p",0,"  "]]), false).markdown(8192).is_none());
    }

    #[test]
    fn only_a_same_site_https_markdown_link_is_fetched() {
        let page = "https://developers.cloudflare.com/workers/";
        assert!(same_site(page, "https://developers.cloudflare.com/workers/index.md"));
        assert!(same_site("https://vercel.com/docs", "https://vercel.com/docs.md"));
        assert!(same_site("https://docs.example.co.uk/a", "https://www.example.co.uk/a.md"));
        for href in [
            "http://developers.cloudflare.com/a.md",
            "https://127.0.0.1:11434/api.md",
            "https://localhost/a.md",
            "https://user@developers.cloudflare.com/a.md",
            "https://intranet/a.md",
            "https://other.co.uk/a.md",
            "https://evil.example/a.md",
            "",
        ] {
            assert!(!same_site(page, href), "{href}");
        }
        assert!(!same_site("https://a.co.uk/", "https://b.co.uk/x.md"));
        assert_eq!(bounded("# Title\n\nBody", 8192).unwrap(), "# Title\n\nBody");
        assert_eq!(
            bounded("A [note] then [the guide](https://a.example/g) and ![chart](c.png).\n```\n[keep](x)\n```", 8192).unwrap(),
            "A [note] then the guide and chart.\n```\n[keep](x)\n```"
        );
        assert!(bounded("<!doctype html>", 8192).is_none());
        let long = format!("{}\nlast line", "line\n".repeat(3000));
        let cut = bounded(&long, 8192).unwrap();
        assert!(cut.len() <= 8192 && cut.ends_with(MORE) && !cut.contains("last line"));
    }
}
