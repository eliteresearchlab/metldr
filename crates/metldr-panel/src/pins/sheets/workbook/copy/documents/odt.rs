//! Plain, direct paragraphs and direct styled spans in ODF text.
use super::*;

const MIME_TYPE: &str = "application/vnd.oasis.opendocument.text";
pub(super) const CONTENT: &str = "content.xml";
const PARTS: &[(&str, &str)] = &[
    (CONTENT, "text/xml"),
    ("styles.xml", "text/xml"),
    ("settings.xml", "text/xml"),
    ("meta.xml", "text/xml"),
    ("manifest.rdf", "application/rdf+xml"),
    ("Configurations2/", "application/vnd.sun.xml.ui.configuration"),
    ("Thumbnails/thumbnail.png", "image/png"),
];

// Inspect all style definitions, including inherited and unreferenced ones.
// Never treat a consumer's plain-text export as visibility evidence.
fn guard(event: &Event) -> Result<()> {
    match event {
        Event::StartElement { name, attributes: a, .. } => {
            let key = name.local_name.as_str();
            if matches!(
                key,
                "tracked-changes"
                    | "changed-region"
                    | "change"
                    | "change-start"
                    | "change-end"
                    | "change-info"
                    | "insertion"
                    | "deletion"
                    | "format-change"
                    | "hidden-text"
                    | "hidden-paragraph"
                    | "conditional-text"
                    | "section"
                    | "section-source"
                    | "annotation"
                    | "annotation-end"
                    | "script"
                    | "event-listener"
                    | "object"
                    | "object-ole"
                    | "binary-data"
                    | "map"
                    | "encryption-data"
                    | "dde-connection"
            ) || a.iter().any(|v| {
                matches!(
                    v.name.local_name.as_str(),
                    "href"
                        | "condition"
                        | "visibility"
                        | "display"
                        | "hidden"
                        | "is-hidden"
                        | "protected"
                        | "protection-key"
                        | "track-changes"
                        | "changes-protection-key"
                        | "macro-name"
                        | "formula"
                ) || (v.name.local_name == "name" && matches!(v.value.as_str(), "RecordChanges" | "TrackChanges"))
            }) {
                return Err(UNSUPPORTED);
            }
        }
        Event::ProcessingInstruction { .. } => return Err(UNSUPPORTED),
        _ => {}
    }
    Ok(())
}

fn check(book: &mut Book<'_>) -> Result<()> {
    if book.zip.len() > PARTS.len() + 2 {
        return Err(LIMIT);
    }
    let mut files = HashSet::new();
    for i in 0..book.zip.len() {
        let entry = book.zip.by_index_data(i).map_err(|_| BAD)?;
        let path = std::str::from_utf8(entry.name_raw()).map_err(|_| BAD)?.to_owned();
        match path.as_str() {
            "mimetype" if entry.size() == MIME_TYPE.len() as u64 => {
                book.consume(i, |input| {
                    let mut bytes = [0; MIME_TYPE.len()];
                    input.read_exact(&mut bytes).map_err(|_| BAD)?;
                    if bytes != MIME_TYPE.as_bytes() {
                        return Err(BAD);
                    }
                    Ok(())
                })?;
                files.insert("/".to_owned());
            }
            "META-INF/manifest.xml" => {}
            _ if PARTS.iter().any(|(p, _)| path == *p) => {
                if path != CONTENT && (path.ends_with(".xml") || path.ends_with(".rdf")) {
                    let mut key = false;
                    book.xml(&path, |_, event| {
                        guard(event)?;
                        match event {
                            Event::EndElement { .. } if key => key = false,
                            _ if key => return Err(UNSUPPORTED),
                            Event::StartElement { attributes: a, .. }
                                if a.iter()
                                    .any(|v| v.name.local_name == "name" && v.value == "RedlineProtectionKey") =>
                            {
                                key = true
                            }
                            _ => {}
                        }
                        Ok(())
                    })?;
                }
                files.insert(path);
            }
            _ => return Err(UNSUPPORTED),
        }
    }
    if !files.contains("/") {
        return Err(BAD);
    }
    book.xml("META-INF/manifest.xml", |stack, event| {
        guard(event)?;
        if let Event::StartElement { name, attributes: a, .. } = event {
            if name.namespace.as_deref() != Some(MANIFEST) {
                return Err(BAD);
            }
            match (stack.len(), name.local_name.as_str()) {
                (1, "manifest") => {}
                (2, "file-entry") => {
                    let part = attr(a, MANIFEST, "full-path").ok_or(BAD)?;
                    let mime = attr(a, MANIFEST, "media-type").ok_or(BAD)?;
                    if !files.remove(part) || !((part == "/" && mime == MIME_TYPE) || PARTS.contains(&(part, mime))) {
                        return Err(BAD);
                    }
                }
                _ => return Err(UNSUPPORTED),
            }
        }
        Ok(())
    })?;
    if !files.is_empty() {
        return Err(BAD);
    }
    Ok(())
}

pub(super) fn scan(book: &mut Book<'_>, raw: &str, search: &mut Search) -> Result<()> {
    check(book)?;
    let mut tags = Tags::default();
    let (mut body, mut content) = (false, false);
    let mut run = 0;
    let mut literal = None;
    book.xml(CONTENT, |stack, event| {
        guard(event)?;
        let depth = stack.len();
        match event {
            Event::StartElement { name, attributes: a, .. } => {
                tags.open(raw)?;
                let key = name.local_name.as_str();
                let namespace = name.namespace.as_deref().unwrap_or("");
                match (depth, namespace, key) {
                    (1, OFFICE, "document-content") => {}
                    (2, OFFICE, "body") if !body => body = true,
                    (2, OFFICE, "scripts" | "font-face-decls" | "automatic-styles") if !body => {}
                    (_, _, _) if depth > 2 && !body => {}
                    (3, OFFICE, "text") if body && !content => content = true,
                    (4, TEXT, "sequence-decls") if content => {}
                    (5, TEXT, "sequence-decl") if stack[3] == "sequence-decls" => {}
                    (4, TEXT, "p")
                        if content
                            && only(a, &[(TEXT, "style-name"), ("http://www.w3.org/XML/1998/namespace", "id")]) =>
                    {
                        search.begin();
                        run = 0;
                        if search.wants(run) {
                            literal = tags.literal(raw);
                        }
                    }
                    (5, TEXT, "span") if stack[3] == "p" && only(a, &[(TEXT, "style-name")]) => {
                        run += 1;
                        if search.wants(run) {
                            literal = tags.literal(raw);
                        }
                    }
                    (5, TEXT, "page-number") if stack[3] == "p" => search.exclude(),
                    _ => return Err(UNSUPPORTED),
                }
            }
            Event::Characters(s) => {
                if let Some(text) = &mut literal {
                    append(&mut text.text, s)?;
                }
            }
            Event::EndElement { .. } => {
                if let Some(text) = literal.take()
                    && text.text.trim() == text.text
                    && !text.text.contains("  ")
                {
                    search.push(run, text);
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    if !content {
        return Err(BAD);
    }
    Ok(())
}
