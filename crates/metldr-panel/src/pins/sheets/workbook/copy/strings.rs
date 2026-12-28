use super::*;

pub(super) const SST: &str = "xl/sharedStrings.xml";

#[derive(Default)]
pub(super) struct Strings {
    refs: HashMap<usize, usize>,
    edits: HashMap<usize, (String, String)>,
}

impl Strings {
    pub(super) fn needed(&self) -> bool {
        !self.refs.is_empty()
    }
    pub(super) fn reference(&mut self, index: usize) -> Result<()> {
        if index >= 65536 {
            return Err(LIMIT);
        }
        *self.refs.entry(index).or_default() += 1;
        Ok(())
    }
    pub(super) fn edit(&mut self, index: usize, old: &str, new: &str) -> Result<()> {
        if self.edits.insert(index, (old.to_owned(), new.to_owned())).is_some() {
            return Err(BAD);
        }
        Ok(())
    }
    pub(super) fn replace(mut self, book: &mut Book<'_>, raw: &str) -> Result<Option<String>> {
        let (mut index, mut pos, mut seen) = (0, 0, false);
        let mut spans = Vec::new();
        let mut unique = HashSet::new();
        let mut value = String::new();
        let mut span = 0..0;
        book.xml(SST, |path, event| {
            match event {
                Event::StartElement { attributes: a, .. } => {
                    let open = tag(raw, &mut pos)?;
                    match path {
                        ["sst"] if only(a, &[("", "count"), ("", "uniqueCount")]) => {
                            if attr(a, "", "count")
                                .map(number)
                                .transpose()?
                                .is_some_and(|v| v != self.refs.values().sum::<usize>())
                                || attr(a, "", "uniqueCount")
                                    .map(number)
                                    .transpose()?
                                    .is_some_and(|v| v != self.refs.len())
                            {
                                return Err(BAD);
                            }
                        }
                        ["sst", "si"] if a.is_empty() => {
                            seen = false;
                            value.clear();
                        }
                        ["sst", "si", "t"]
                            if !seen
                                && only(a, &[("http://www.w3.org/XML/1998/namespace", "space")])
                                && !raw[open].ends_with("/>") =>
                        {
                            seen = true;
                            span = pos..pos + raw[pos..].find('<').ok_or(BAD)?;
                        }
                        _ => return Err(BAD),
                    }
                }
                Event::Characters(text) if path == ["sst", "si", "t"] => append(&mut value, text)?,
                Event::Characters(text) if !text.trim().is_empty() => return Err(BAD),
                Event::EndElement { .. } if path == ["sst", "si"] => {
                    let count = self.refs.remove(&index).ok_or(BAD)?;
                    if !seen {
                        return Err(BAD);
                    }
                    if let Some((old, new)) = self.edits.remove(&index) {
                        if count != 1 || old != value {
                            return Err("shared text is used by another cell");
                        }
                        spans.push((span.clone(), xml::escape::escape_str_pcdata(&new).into_owned()));
                        value = new;
                    }
                    if !unique.insert(std::mem::take(&mut value)) {
                        return Err("duplicate shared text");
                    }
                    index += 1;
                }
                Event::ProcessingInstruction { .. } => return Err(BAD),
                _ => {}
            }
            Ok(())
        })?;
        if !self.refs.is_empty() || !self.edits.is_empty() {
            return Err(BAD);
        }
        rewrite(raw, spans)
    }
}
