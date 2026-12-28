//! Save a table from its cells, including any rows beyond the visible preview.
use super::super::{FlowError, Menu, activities, composer, copy::{self, Target}, theme};
use super::{El, Event, Palette, State, Tables, TagEnd, Typography, row};
use metldr_ui::menu;
use serde::Serializer;
use std::{collections::HashMap, io::Write};

const LIMIT: usize = 1_048_576;

#[derive(Clone, Copy)]
enum Format {
    Copy,
    Csv,
    Json,
}

pub(super) fn actions(tables: Tables<'_>, index: usize, t: Typography, p: &Palette) -> El {
    let id = tables.id.to_owned();
    let key = format!("save-table:{index}:{id}");
    let open = tables.open == Some(index);
    let button = row()
        .key(&key)
        .min_h(theme::TARGET)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(8.0)
        .hover(p.hover)
        .press(p.hover_2)
        .label("Save table")
        .child(t.legend("Save table").font(t.font(12.0, 400.0)).color(p.ink_2))
        .child(::rune::el::icon(&composer::CHEVRON, 11.0).color(p.ink_2));
    let trigger = menu::trigger(
        button,
        "table-formats",
        open,
        |_| ("table-csv".into(), "table-json".into()),
        move |state: &mut State, open, tx| {
            state.sound(crate::interaction_audio::Cue::Press);
            state.source_engaged = false;
            state.menu = open.map(|_| Menu::Table(id.clone(), index));
            if open == Some(menu::Open::First) {
                tx.focus("table-csv");
            }
        },
    );
    let target = tables.table;
    let actions = row().w_full().justify_end().child(copy::button(tables, target, p)).child(trigger);
    if !open {
        return actions;
    }
    let item = |key: &str, label: &str, format| {
        let id = tables.id.to_owned();
        let option = composer::menu_row(t, p, key.into(), label.into(), "", false)
            .h(theme::TARGET)
            .label(label)
            .press(p.hover_2);
        menu::item(option, false, move |state: &mut State, _| save(state, &id, target, format), composer::close_menu)
    };
    let options = composer::menu_panel(p)
        .key("table-formats")
        .w(132.0)
        .child(item("table-csv", "CSV", Format::Csv))
        .child(item("table-json", "JSON", Format::Json));
    actions.child(menu::popup(options, "Save table as", &key, ::rune::Side::Top, theme::pop_in(p), composer::close_menu))
}

pub(in super::super) fn clipboard(state: &State, id: &str, target: Target) -> Option<String> {
    data(state, id, target, None, Format::Copy)
}

fn data(state: &State, id: &str, target: Target, text: Option<&str>, format: Format) -> Option<String> {
    match target {
        Target::Table(_) => markdown(super::block(text?, target)?.1, format),
        Target::ActivityTable(token) => state.activities.with_table(id, token, |table| {
            encode(table.columns(), table.rows(), format, LIMIT)
        }),
        Target::Collection(..) => {
            let saved = state.updates.as_ref()?.collection.borrow();
            let collection = saved.as_ref()?;
            // Collections bound the text and headings at capture. Export beyond the preview.
            encode(&collection.columns, &collection.rows, format, usize::MAX)
        }
        _ => None,
    }
}

pub(in super::super) fn copy_rows<'a>(events: impl Iterator<Item = Event<'a>>) -> Option<String> {
    markdown(events, Format::Copy)
}

// Feed one row at a time to the bounded writer. Reject oversized text before copying it.
fn markdown<'a>(mut events: impl Iterator<Item = Event<'a>>, format: Format) -> Option<String> {
    let mut remaining = LIMIT;
    let mut finished = false;
    let rows = std::iter::from_fn(|| {
        let mut row = Vec::new();
        let mut cell = String::new();
        for event in events.by_ref() {
            match event {
                Event::End(TagEnd::TableCell) => row.push(std::mem::take(&mut cell)),
                Event::End(TagEnd::TableHead | TagEnd::TableRow) => return Some(row),
                Event::End(TagEnd::Table) => {
                    finished = true;
                    break;
                }
                event => {
                    let text = super::plain(&event);
                    remaining = remaining.checked_sub(text.len())?;
                    cell.push_str(text);
                }
            }
        }
        None
    });
    let text = encode_rows(rows, format, LIMIT)?;
    finished.then_some(text)
}

fn save(state: &State, id: &str, target: Target, format: Format) {
    let (extension, mime) = match format {
        Format::Copy | Format::Csv => ("csv", "text/csv"),
        Format::Json => ("json", "application/json"),
    };
    let Some(updates) = &state.updates else { return };
    let text = {
        let presentation = updates.presentation.borrow();
        let source = presentation.messages.messages.iter().find(|m| m.id() == id).and_then(|m| m.text());
        data(state, id, target, source, format)
    };
    let Some(text) = text else {
        state.fail(FlowError::Host("This table is too large to save. The file limit is 1 MiB.".into()));
        return;
    };
    let title = state.core().and_then(|core| state.tabs.title(&core.scope.conversation)).map(str::to_owned);
    let gateway = state.gateway().cloned();
    let updates = state.updates.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let title = match gateway {
            Some(chat) => chat.file_title().await,
            None => title,
        };
        let name = metldr_conversation::file_name(title.as_deref().unwrap_or_default(), "metldr-table", extension);
        if activities::download(&name, mime, &text).is_err() && let Some(updates) = updates {
            updates.finish(Err(FlowError::Host("The table could not be saved.".into())));
        }
    });
}

pub(in super::super) fn ledger(columns: &[String], rows: &[Vec<String>]) -> Option<String> {
    encode(columns, rows, Format::Json, crate::projects::MAX_FILE as usize)
}

fn encode(columns: &[String], rows: &[Vec<String>], format: Format, limit: usize) -> Option<String> {
    encode_rows(std::iter::once(columns).chain(rows.iter().map(Vec::as_slice)), format, limit)
}

fn encode_rows(rows: impl Iterator<Item = impl AsRef<[String]>>, format: Format, limit: usize) -> Option<String> {
    let mut out = Output(Vec::with_capacity(256), limit);
    match format {
        Format::Copy | Format::Csv => delimited(&mut out, rows, matches!(format, Format::Copy)).ok()?,
        Format::Json => json(&mut out, rows).ok()?,
    }
    String::from_utf8(out.0).ok()
}

/// Bound the file as it grows, including JSON that repeats a long heading for every row.
struct Output(Vec<u8>, usize);

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.1 - self.0.len() {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn delimited(out: &mut impl Write, rows: impl Iterator<Item = impl AsRef<[String]>>, copy: bool) -> std::io::Result<()> {
    if !copy {
        out.write_all(b"\xef\xbb\xbf")?;
    }
    for (i, row) in rows.enumerate() {
        if i != 0 {
            out.write_all(if copy { b"\n" } else { b"\r\n" })?;
        }
        for (n, cell) in row.as_ref().iter().enumerate() {
            if n > 0 {
                out.write_all(if copy { b"\t" } else { b"," })?;
            }
            let quote = !copy || cell.contains('"');
            if quote {
                out.write_all(b"\"")?;
            }
            if cell.starts_with(['=', '+', '-', '@', '\t', '\r']) && !cell.parse::<f64>().is_ok_and(f64::is_finite) {
                out.write_all(b"'")?;
            }
            let flat;
            let cell = if copy && cell.contains(['\t', '\r', '\n']) {
                flat = cell.replace(['\t', '\r', '\n'], " ");
                &flat
            } else { cell };
            for part in cell.split_inclusive('"') {
                out.write_all(part.as_bytes())?;
                if part.ends_with('"') {
                    out.write_all(b"\"")?;
                }
            }
            if quote {
                out.write_all(b"\"")?;
            }
        }
    }
    if !copy {
        out.write_all(b"\r\n")?;
    }
    Ok(())
}

/// Reserve real headings first so a numbered duplicate never takes another column's name.
fn headings(columns: &[String]) -> Vec<String> {
    let mut counts: HashMap<_, _> = columns.iter().map(|name| (name.as_str(), 0)).collect();
    columns.iter().map(|name| {
        let base = if name.trim().is_empty() { "" } else { name };
        loop {
            let n = counts.entry(base).or_default();
            *n += 1;
            let key = match (base, *n) {
                ("", n) => format!("Column {n}"),
                (_, 1) => return name.clone(),
                (_, n) => format!("{base} ({n})"),
            };
            if !counts.contains_key(key.as_str()) {
                return key;
            }
        }
    }).collect()
}

fn json(out: &mut impl Write, mut rows: impl Iterator<Item = impl AsRef<[String]>>) -> std::io::Result<()> {
    out.write_all(b"[")?;
    let keys = headings(rows.next().ok_or(std::io::ErrorKind::InvalidData)?.as_ref());
    for (n, row) in rows.enumerate() {
        if n > 0 {
            out.write_all(b",")?;
        }
        serde_json::Serializer::new(&mut *out).collect_map(keys.iter().zip(row.as_ref()))?;
    }
    out.write_all(b"]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_quotes_cells_and_guards_formulas_but_keeps_numbers() {
        let rows = [vec!["=1+2".into(), "Café, \"A\"\nB".into()], vec!["-2.5".into(), "+3-1".into()]];
        assert_eq!(encode(&rows[0], &rows[1..], Format::Copy, LIMIT).unwrap(), "'=1+2\t\"Café, \"\"A\"\" B\"\n-2.5\t'+3-1");
        assert_eq!(encode(&rows[0], &rows[1..], Format::Csv, LIMIT).unwrap(), "\u{feff}\"'=1+2\",\"Café, \"\"A\"\"\nB\"\r\n\"-2.5\",\"'+3-1\"\r\n");
    }

    #[test]
    fn copy_keeps_quotes_literal_and_cells_separate() {
        let cells = ["\"=1+1\"", "\"open", "001"].map(String::from);
        assert_eq!(encode(&cells, &[], Format::Copy, LIMIT).unwrap(), "\"\"\"=1+1\"\"\"\t\"\"\"open\"\t001");
    }

    #[test]
    fn json_preserves_repeated_and_blank_columns_as_text() {
        let rows = [vec!["x".into(), "x".into(), "x (2)".into(), "".into()], vec!["01".into(), "2".into(), "3".into(), "4".into()]];
        assert_eq!(encode(&rows[0], &rows[1..], Format::Json, LIMIT).unwrap(), r#"[{"x":"01","x (3)":"2","x (2)":"3","Column 1":"4"}]"#);
    }
}
