//! Direct WordprocessingML runs, excluding field and revision paragraphs.
use super::*;

pub(super) const MAIN: &str = "word/document.xml";
const MAIN_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";

fn package_check(book: &mut Book<'_>) -> Result<()> {
    let (mut root, mut main_type) = (false, false);
    if book.zip.len() > 16 {
        return Err(LIMIT);
    }
    for i in 0..book.zip.len() {
        let file = book.zip.by_index_data(i).map_err(|_| BAD)?;
        let part = std::str::from_utf8(file.name_raw()).map_err(|_| BAD)?.to_owned();
        match part.as_str() {
            MAIN => continue,
            "[Content_Types].xml"
            | "_rels/.rels"
            | "word/_rels/document.xml.rels"
            | "word/styles.xml"
            | "word/settings.xml"
            | "word/fontTable.xml"
            | "word/numbering.xml"
            | "word/theme/theme1.xml"
            | "docProps/app.xml"
            | "docProps/core.xml" => {}
            _ => return Err(UNSUPPORTED),
        }
        book.xml(&part, |_, event| {
            if matches!(event, Event::ProcessingInstruction { .. }) {
                return Err(BAD);
            }
            let Event::StartElement { name, attributes: a, .. } = event else { return Ok(()) };
            let local = name.local_name.as_str();
            if matches!(
                local,
                "vanish"
                    | "webHidden"
                    | "specVanish"
                    | "documentProtection"
                    | "writeProtection"
                    | "attachedTemplate"
                    | "altChunk"
                    | "object"
                    | "oleObject"
            ) || (local == "trackRevisions" && !matches!(attr(a, WORD, "val"), Some("0" | "false" | "off")))
            {
                return Err(UNSUPPORTED);
            }
            if part == "[Content_Types].xml"
                && local == "Override"
                && attr(a, "", "PartName") == Some("/word/document.xml")
            {
                if name.namespace.as_deref() != Some(TYPES)
                    || attr(a, "", "ContentType") != Some(MAIN_TYPE)
                    || std::mem::replace(&mut main_type, true)
                {
                    return Err(BAD);
                }
            }
            if part.ends_with(".rels") && local == "Relationship" {
                if name.namespace.as_deref() != Some(PKG)
                    || attr(a, "", "TargetMode").unwrap_or("Internal") != "Internal"
                {
                    return Err(UNSUPPORTED);
                }
                let target = attr(a, "", "Target").ok_or(BAD)?;
                if !safe_path(target) || target.contains(['%', ':', '\\', '#', '?']) {
                    return Err(BAD);
                }
                if part == "_rels/.rels" {
                    if attr(a, "", "Type").and_then(|s| s.strip_prefix(REL)) == Some("/officeDocument") {
                        if target != MAIN || std::mem::replace(&mut root, true) {
                            return Err(BAD);
                        }
                    } else if !matches!(target, "docProps/core.xml" | "docProps/app.xml") {
                        return Err(UNSUPPORTED);
                    }
                } else if !matches!(
                    target,
                    "styles.xml" | "settings.xml" | "fontTable.xml" | "numbering.xml" | "theme/theme1.xml"
                ) {
                    return Err(UNSUPPORTED);
                }
            }
            Ok(())
        })?;
    }
    if !root || !main_type {
        return Err(BAD);
    }
    Ok(())
}

#[derive(Default)]
enum Field {
    #[default]
    Outside,
    Instruction(String),
    Value,
}

impl Field {
    fn change(&mut self, kind: Option<&str>) -> Result<()> {
        *self = match (&*self, kind) {
            (Self::Outside, Some("begin")) => Self::Instruction(String::new()),
            (Self::Instruction(code), Some("separate")) if code.trim() == "PAGE" => Self::Value,
            (Self::Value, Some("end")) => Self::Outside,
            _ => return Err(UNSUPPORTED),
        };
        Ok(())
    }
}

pub(super) fn scan(book: &mut Book<'_>, raw: &str, search: &mut Search) -> Result<()> {
    package_check(book)?;
    let mut tags = Tags::default();
    let mut body = false;
    let mut section = false;
    let mut field = Field::Outside;
    let mut run = 0;
    let mut simple = false;
    let mut literal = None;
    book.xml(MAIN, |stack, event| {
        let depth = stack.len();
        match event {
            Event::StartElement { name, attributes: a, .. } => {
                tags.open(raw)?;
                if name.namespace.as_deref() != Some(WORD) {
                    return Err(UNSUPPORTED);
                }
                let key = name.local_name.as_str();
                match (depth, key) {
                    (1, "document") => {}
                    (2, "body") if !body => body = true,
                    (3, "sectPr") if !section => section = true,
                    (3, "p") if !section => {
                        search.begin();
                        run = 0;
                    }
                    (0..=3, _) | (_, "p" | "body" | "document") => return Err(UNSUPPORTED),
                    (4, "r") if stack[2] == "w:p" => {
                        run += 1;
                        simple = search.wants(run);
                        literal = None;
                    }
                    (4, "pPr") => {}
                    (4, _) if stack[2] == "w:p" => search.exclude(),
                    (5, _) if stack[2..4] == ["w:p", "w:r"] && simple => match key {
                        "rPr" if literal.is_none() => {}
                        "t" if literal.is_none() => {
                            literal = tags.literal(raw);
                            simple = literal.is_some();
                        }
                        _ => simple = false,
                    },
                    _ => {}
                }
                match key {
                    "altChunk" | "object" | "drawing" | "pict" | "sdt" | "tbl" | "hyperlink" | "vanish"
                    | "webHidden" | "specVanish" | "fldSimple" | "permStart" | "permEnd" | "subDoc"
                    | "delInstrText" | "documentProtection" | "writeProtection" | "trackRevisions" => {
                        return Err(UNSUPPORTED);
                    }
                    "ins" | "del" if depth != 4 || stack[2] != "w:p" => return Err(UNSUPPORTED),
                    "fldChar" | "instrText" => {
                        if depth != 5 || stack[2..4] != ["w:p", "w:r"] {
                            return Err(UNSUPPORTED);
                        }
                        search.exclude();
                        if key == "fldChar" {
                            field.change(attr(a, WORD, "fldCharType"))?;
                        } else if !matches!(field, Field::Instruction(_)) {
                            return Err(UNSUPPORTED);
                        }
                    }
                    _ if key.starts_with("move") || key.ends_with("Change") => return Err(UNSUPPORTED),
                    _ => {}
                }
            }
            Event::Characters(s) => match stack.last() {
                Some(&"w:t") if depth == 5 && simple => {
                    if let Some(text) = &mut literal {
                        append(&mut text.text, s)?;
                    }
                }
                Some(&"w:instrText") => {
                    let Field::Instruction(code) = &mut field else { return Err(UNSUPPORTED) };
                    append(code, s)?;
                }
                _ => {}
            },
            Event::EndElement { .. } if depth == 4 && stack[3] == "w:r" => {
                if simple && let Some(text) = literal.take() {
                    search.push(run, text);
                }
                simple = false;
            }
            Event::EndElement { .. } if depth == 3 && !matches!(field, Field::Outside) => return Err(UNSUPPORTED),
            Event::ProcessingInstruction { .. } => return Err(UNSUPPORTED),
            _ => {}
        }
        Ok(())
    })?;
    if !body {
        return Err(BAD);
    }
    Ok(())
}
