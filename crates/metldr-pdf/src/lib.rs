//! PDF reading for the extension: the document as markdown (headings, lists, tables, links),
//! read by PDFium in the browser.

#[cfg(target_arch = "wasm32")]
mod page_export;
#[cfg(target_arch = "wasm32")]
mod read;
#[cfg(target_arch = "wasm32")]
mod wasi;

/// Reuse the full Markdown buffer. A scanned page can have a fence but no text.
#[cfg(any(test, target_arch = "wasm32"))]
fn joined<'a>(mut out: String, pages: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    out.clear();
    for (text, page) in pages {
        if text.trim().is_empty() || page.trim().is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(page);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn pages_without_text_leave_no_gap() {
        let pages = [("One", "# One"), (" \n", "```text\n\n```"), ("Two", "Two")];
        let buffer = String::from("original longer document");
        let start = buffer.as_ptr();
        let text = super::joined(buffer, pages.into_iter());
        assert_eq!(text, "# One\n\nTwo");
        assert_eq!(text.as_ptr(), start);
    }
}
