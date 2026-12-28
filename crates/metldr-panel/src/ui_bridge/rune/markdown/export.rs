//! Save a table from its cells, including any rows beyond the visible preview.
use super::super::{FlowError, Menu, activities, collect, composer, theme};
use super::{El, Inline, Palette, State, Tables, Typography, row};
use metldr_ui::menu;
use serde::Serializer;
use std::{collections::HashMap, io::Write, rc::Rc};

const LIMIT: usize = 1_048_576;

#[derive(Clone, Copy)]
enum Format {
    Copy,
    Csv,
    Json,
}

pub(super) fn actions(tables: Tables<'_>, index: usize, rows: &[Vec<Inline>], t: Typography, p: &Palette) -> El {
    let id = tables.id.to_owned();
    let key = format!("save-table:{index}:{id}");
    let open = tables.open == Some(index);
    let button = row()
        .key(&key)
        .min_h(44.0)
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
        |_| ("table-csv".into(), "table-copy".into()),
        move |state: &mut State, open, tx| {
            state.sound(crate::interaction_audio::Cue::Press);
            state.source_engaged = false;
            state.menu = open.map(|_| Menu::Table(id.clone(), index));
            if open == Some(menu::Open::First) {
                tx.focus("table-csv");
            }
        },
    );
    let actions = row().w_full().justify_end().child(trigger);
    if !open {
        return actions;
    }
    // A collection already holds the full text. Only copy cells drawn from Markdown.
    let cells = (tables.id != collect::KEY).then(|| {
        let text = rows.iter().map(|row| row.iter().map(|cell| cell.text.clone()).collect());
        text.collect::<Rc<[Vec<String>]>>()
    });
    let item = |key: &str, label: &str, format| {
        let cells = cells.clone();
        let option = composer::menu_row(t, p, key.into(), label.into(), "", false)
            .h(44.0)
            .label(label)
            .press(p.hover_2);
        menu::item(option, false, move |state: &mut State, _| save(state, cells.as_deref(), format), composer::close_menu)
    };
    let options = composer::menu_panel(p)
        .key("table-formats")
        .w(132.0)
        .child(item("table-csv", "CSV", Format::Csv))
        .child(item("table-json", "JSON", Format::Json))
        .child(item("table-copy", "Copy", Format::Copy));
    actions.child(menu::popup(options, "Save table as", &key, ::rune::Side::Top, theme::pop_in(p), composer::close_menu))
}

fn save(state: &State, cells: Option<&[Vec<String>]>, format: Format) {
    let (extension, mime) = match format {
        Format::Copy | Format::Csv => ("csv", "text/csv"),
        Format::Json => ("json", "application/json"),
    };
    let text = if let Some(rows) = cells {
        let Some((columns, rows)) = rows.split_first() else { return };
        encode(columns, rows, format, LIMIT)
    } else {
        let Some(updates) = &state.updates else { return };
        let saved = updates.collection.borrow();
        let Some(collection) = saved.as_ref() else { return };
        // Both the text and the number and length of the repeated JSON headings are bounded.
        encode(&collection.columns, &collection.rows, format, usize::MAX)
    };
    let Some(text) = text else {
        state.fail(FlowError::Host("This table is too large to save. The file limit is 1 MiB.".into()));
        return;
    };
    let title = state.core().and_then(|core| state.tabs.title(&core.scope.conversation)).map(str::to_owned);
    let gateway = state.gateway().cloned();
    let updates = state.updates.clone();
    wasm_bindgen_futures::spawn_local(async move {
        if matches!(format, Format::Copy) {
            if activities::copy_text(&text).await.is_err() && let Some(updates) = updates {
                updates.finish(Err(FlowError::Host("The table could not be copied.".into())));
            }
            return;
        }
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
    let mut out = Output(Vec::with_capacity(256), limit);
    match format {
        Format::Copy | Format::Csv => delimited(&mut out, columns, rows, matches!(format, Format::Copy)).ok()?,
        Format::Json => json(&mut out, columns, rows).ok()?,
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

fn delimited(out: &mut impl Write, columns: &[String], rows: &[Vec<String>], copy: bool) -> std::io::Result<()> {
    if !copy {
        out.write_all(b"\xef\xbb\xbf")?;
    }
    for (i, row) in std::iter::once(columns).chain(rows.iter().map(Vec::as_slice)).enumerate() {
        if i != 0 {
            out.write_all(if copy { b"\n" } else { b"\r\n" })?;
        }
        for (n, cell) in row.iter().enumerate() {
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

fn json(out: &mut impl Write, columns: &[String], rows: &[Vec<String>]) -> std::io::Result<()> {
    out.write_all(b"[")?;
    let keys = headings(columns);
    for (n, row) in rows.iter().enumerate() {
        if n > 0 {
            out.write_all(b",")?;
        }
        serde_json::Serializer::new(&mut *out).collect_map(keys.iter().zip(row))?;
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
