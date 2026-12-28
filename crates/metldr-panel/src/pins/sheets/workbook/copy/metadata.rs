use super::*;

const ODS_PARTS: &[(&str, &str)] = &[
    ("content.xml", "text/xml"),
    ("styles.xml", "text/xml"),
    ("meta.xml", "text/xml"),
    ("settings.xml", "text/xml"),
    ("Configurations2/", "application/vnd.sun.xml.ui.configuration"),
    ("manifest.rdf", "application/rdf+xml"),
    ("Thumbnails/thumbnail.png", "image/png"),
];

fn xlsx_type(path: &str) -> Result<(&'static str, &'static str)> {
    Ok(match path {
        "xl/workbook.xml" => {
            ("officeDocument", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml")
        }
        "xl/styles.xml" => ("styles", "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"),
        "xl/theme/theme1.xml" => ("theme", "application/vnd.openxmlformats-officedocument.theme+xml"),
        "xl/sharedStrings.xml" => {
            ("sharedStrings", "application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml")
        }
        "docProps/core.xml" => {
            ("metadata/core-properties", "application/vnd.openxmlformats-package.core-properties+xml")
        }
        "docProps/app.xml" => {
            ("extended-properties", "application/vnd.openxmlformats-officedocument.extended-properties+xml")
        }
        _ if path
            .strip_prefix("xl/worksheets/sheet")
            .and_then(|s| s.strip_suffix(".xml"))
            .is_some_and(|s| !s.starts_with('0') && number(s).is_ok()) =>
        {
            ("worksheet", "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml")
        }
        _ => return Err(BAD),
    })
}

fn passive(book: &mut Book<'_>, name: &str) -> Result<()> {
    book.xml(name, |_, event| {
        match event {
            Event::ProcessingInstruction { .. } => return Err(BAD),
            Event::StartElement { name, attributes: a, .. }
                if matches!(
                    name.local_name.as_str(),
                    "script" | "event-listener" | "object" | "f" | "formula" | "externalReference" | "binary-data"
                ) || a.iter().any(|v| {
                    matches!(v.name.local_name.as_str(), "href" | "formula" | "macro-name" | "target-frame-name")
                }) =>
            {
                return Err(BAD);
            }
            _ => {}
        }
        Ok(())
    })
}

pub(super) fn parts(book: &mut Book<'_>, sheet: &str) -> Result<Vec<(String, bool)>> {
    if book.zip.len() > 128 {
        return Err(LIMIT);
    }
    let ods = book.has("content.xml");
    let mut entries = HashSet::new();
    let mut size = 0;
    for i in 0..book.zip.len() {
        let file = book.zip.by_index_data(i).map_err(|_| BAD)?;
        size += file.size();
        if file.size() > package::PART as u64 || size > 32 << 20 {
            return Err(LIMIT);
        }
        let name = std::str::from_utf8(file.name_raw()).map_err(|_| BAD)?.to_owned();
        if !entries.insert(name) {
            return Err(BAD);
        }
    }
    if ods {
        for path in ["mimetype", "META-INF/manifest.xml"] {
            if !entries.remove(path) {
                return Err(BAD);
            }
        }
        if !entries.iter().all(|s| ODS_PARTS.iter().any(|(path, _)| s == path)) {
            return Err(BAD);
        }
        for path in &entries {
            if matches!(path.as_str(), "styles.xml" | "meta.xml" | "settings.xml" | "manifest.rdf") {
                passive(book, path)?;
            }
        }
        entries.insert("/".into());
        book.xml("META-INF/manifest.xml", |path, event| {
            if let Event::StartElement { name, attributes: a, .. } = event {
                if name.namespace.as_deref() != Some(MANIFEST) {
                    return Err(BAD);
                }
                match (path.len(), name.local_name.as_str()) {
                    (1, "manifest") => {}
                    (2, "file-entry") => {
                        let file = attr(a, MANIFEST, "full-path").ok_or(BAD)?;
                        let mime = attr(a, MANIFEST, "media-type").ok_or(BAD)?;
                        if !entries.remove(file)
                            || !((file == "/" && mime == MIME) || ODS_PARTS.contains(&(file, mime)))
                        {
                            return Err(BAD);
                        }
                    }
                    _ => return Err(BAD),
                }
            }
            Ok(())
        })?;
        if !entries.is_empty() {
            return Err(BAD);
        }
        return Ok(vec![("content.xml".into(), true)]);
    }

    for path in ["[Content_Types].xml", "_rels/.rels", "xl/_rels/workbook.xml.rels"] {
        if !entries.remove(path) {
            return Err(BAD);
        }
    }
    for path in &entries {
        if !matches!(xlsx_type(path)?.0, "worksheet" | "officeDocument" | "sharedStrings") {
            passive(book, path)?;
        }
    }
    let mut overrides = entries.clone();
    let mut defaults = HashSet::new();
    book.xml("[Content_Types].xml", |path, event| {
        if let Event::StartElement { name, attributes: a, .. } = event {
            if name.namespace.as_deref() != Some(TYPES) {
                return Err(BAD);
            }
            match (path.len(), name.local_name.as_str()) {
                (1, "Types") => {}
                (2, "Default") if a.len() == 2 => {
                    let ext = attr(a, "", "Extension").ok_or(BAD)?;
                    let kind = attr(a, "", "ContentType").ok_or(BAD)?;
                    if !matches!(
                        (ext, kind),
                        ("xml", "application/xml")
                            | ("rels", "application/vnd.openxmlformats-package.relationships+xml")
                            | ("jpeg", "image/jpeg")
                            | ("png", "image/png")
                            | ("fntdata", "application/x-fontdata")
                    ) || !defaults.insert(ext.to_owned())
                    {
                        return Err(BAD);
                    }
                }
                (2, "Override") if a.len() == 2 => {
                    let file = attr(a, "", "PartName").and_then(|s| s.strip_prefix('/')).ok_or(BAD)?;
                    if !overrides.remove(file) || attr(a, "", "ContentType") != Some(xlsx_type(file)?.1) {
                        return Err(BAD);
                    }
                }
                _ => return Err(BAD),
            }
        }
        Ok(())
    })?;
    if !overrides.is_empty() || !defaults.contains("rels") || !defaults.contains("xml") {
        return Err(BAD);
    }
    let mut sheets = HashMap::new();
    for (part, base) in [("_rels/.rels", ""), ("xl/_rels/workbook.xml.rels", "xl/")] {
        let mut ids = HashSet::new();
        book.xml(part, |path, event| {
            if let Event::StartElement { attributes: a, .. } = event {
                match path {
                    ["Relationships"] if a.is_empty() => {}
                    ["Relationships", "Relationship"] if a.len() == 3 => {
                        let id = attr(a, "", "Id").ok_or(BAD)?;
                        let file = format!("{}{}", base, attr(a, "", "Target").ok_or(BAD)?);
                        let kind = xlsx_type(&file)?.0;
                        let prefix = if kind == "metadata/core-properties" { PKG } else { REL };
                        if id.is_empty()
                            || id.len() > 256
                            || !ids.insert(id.to_owned())
                            || !entries.remove(&file)
                            || base.is_empty()
                                != matches!(kind, "officeDocument" | "metadata/core-properties" | "extended-properties")
                            || attr(a, "", "Type") != Some(format!("{prefix}/{kind}").as_str())
                        {
                            return Err(BAD);
                        }
                        if kind == "worksheet" {
                            sheets.insert(id.to_owned(), file);
                        }
                    }
                    _ => return Err(BAD),
                }
            }
            Ok(())
        })?;
    }
    if !entries.is_empty() {
        return Err(BAD);
    }
    let mut result = Vec::new();
    let mut sheet_ids = HashSet::new();
    book.xml("xl/workbook.xml", |path, event| {
        if let Event::StartElement { name, attributes: a, .. } = event {
            match path {
                ["workbook"] | ["workbook", "sheets"] if a.is_empty() => {}
                ["workbook", "sheets", "sheet"]
                    if only(a, &[("", "name"), ("", "sheetId"), ("", "state"), (REL, "id")]) =>
                {
                    let id = number(attr(a, "", "sheetId").ok_or(BAD)?)?;
                    if id == 0 || !sheet_ids.insert(id) || attr(a, "", "state").unwrap_or("visible") != "visible" {
                        return Err(BAD);
                    }
                    let target = sheets.remove(attr(a, REL, "id").ok_or(BAD)?).ok_or(BAD)?;
                    result.push((target, attr(a, "", "name") == Some(sheet)));
                }
                ["workbook", "workbookPr"] => {}
                _ if name.namespace.as_deref() == Some(SHEET)
                    && matches!(
                        name.local_name.as_str(),
                        "fileVersion" | "bookViews" | "workbookView" | "calcPr" | "extLst" | "ext"
                    ) => {}
                ["workbook", "?"] if name.local_name == "workbookProtection" && a.is_empty() => {}
                _ if name.namespace.as_deref() == Some("http://schemas.libreoffice.org/")
                    && name.local_name == "extCalcPr" => {}
                _ => return Err(BAD),
            }
        }
        Ok(())
    })?;
    if !sheets.is_empty() || result.iter().filter(|(_, selected)| *selected).count() != 1 {
        return Err(BAD);
    }
    Ok(result)
}
