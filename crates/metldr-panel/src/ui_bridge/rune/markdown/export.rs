//! Save the text the grid drew, without reading the page or parsing the answer again.
use super::super::{FlowError, Menu, activities, composer, theme};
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
    let actions = row().w_full().justify_end().child(trigger);
    if !open {
        return actions;
    }
    // Only the open menu keeps a copy, shared by all choices.
    let text = rows.iter().map(|row| row.iter().map(|cell| cell.text.clone()).collect());
    let cells = Rc::new(text.collect::<Vec<Vec<String>>>());
    let item = |key: &str, label: &str, format| {
        let cells = Rc::clone(&cells);
        let option = composer::menu_row(t, p, key.into(), label.into(), "", false)
            .h(44.0)
            .label(label)
            .press(p.hover_2);
        menu::item(option, false, move |state: &mut State, _| save(state, &cells, format), composer::close_menu)
    };
    let options = composer::menu_panel(p)
        .key("table-formats")
        .w(132.0)
        .child(item("table-csv", "CSV", Format::Csv))
        .child(item("table-copy", "Copy table", Format::Copy))
        .child(item("table-json", "JSON", Format::Json));
    actions.child(menu::popup(options, "Save table as", &key, ::rune::Side::Top, theme::pop_in(p), composer::close_menu))
}

fn save(state: &State, rows: &[Vec<String>], format: Format) {
    let (extension, mime) = match format {
        Format::Copy | Format::Csv => ("csv", "text/csv"),
        Format::Json => ("json", "application/json"),
    };
    let Some(text) = encode(rows, format) else {
        state.fail(FlowError::Host("This table is too large to save. The file limit is 1 MiB.".into()));
        return;
    };
    let title = state.core().and_then(|core| state.tabs.title(&core.scope.conversation)).map(str::to_owned);
    let gateway = state.gateway().cloned();
    let updates = state.updates.clone();
    wasm_bindgen_futures::spawn_local(async move {
        if matches!(format, Format::Copy) {
            if activities::copy_text(text.trim_start_matches('\u{feff}')).await.is_err() && let Some(updates) = updates {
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

fn encode(rows: &[Vec<String>], format: Format) -> Option<String> {
    let mut out = Output(Vec::with_capacity(256));
    match format {
        Format::Copy | Format::Csv => csv(&mut out, rows).ok()?,
        Format::Json => json(&mut out, rows).ok()?,
    }
    String::from_utf8(out.0).ok()
}

/// Bound the file as it grows, including JSON that repeats a long heading for every row.
struct Output(Vec<u8>);

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > LIMIT - self.0.len() {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn csv(out: &mut impl Write, rows: &[Vec<String>]) -> std::io::Result<()> {
    out.write_all(b"\xef\xbb\xbf")?;
    for row in rows {
        for (n, cell) in row.iter().enumerate() {
            if n > 0 {
                out.write_all(b",")?;
            }
            out.write_all(b"\"")?;
            if cell.starts_with(['=', '+', '-', '@', '\t', '\r']) && !cell.parse::<f64>().is_ok_and(f64::is_finite) {
                out.write_all(b"'")?;
            }
            for part in cell.split_inclusive('"') {
                out.write_all(part.as_bytes())?;
                if part.ends_with('"') {
                    out.write_all(b"\"")?;
                }
            }
            out.write_all(b"\"")?;
        }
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

fn json(out: &mut impl Write, rows: &[Vec<String>]) -> std::io::Result<()> {
    out.write_all(b"[")?;
    if let Some((columns, data)) = rows.split_first() {
        let keys = headings(columns);
        for (n, row) in data.iter().enumerate() {
            if n > 0 {
                out.write_all(b",")?;
            }
            serde_json::Serializer::new(&mut *out).collect_map(keys.iter().zip(row))?;
        }
    }
    out.write_all(b"]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_quotes_cells_and_guards_formulas_but_keeps_numbers() {
        let rows = [vec!["=1+2".into(), "Café, \"A\"\nB".into()], vec!["-2.5".into(), "+3-1".into()]];
        assert_eq!(encode(&rows, Format::Csv).unwrap(), "\u{feff}\"'=1+2\",\"Café, \"\"A\"\"\nB\"\r\n\"-2.5\",\"'+3-1\"\r\n");
    }

    #[test]
    fn json_preserves_repeated_and_blank_columns_as_text() {
        let rows = [vec!["x".into(), "x".into(), "x (2)".into(), "".into()], vec!["01".into(), "2".into(), "3".into(), "4".into()]];
        assert_eq!(encode(&rows, Format::Json).unwrap(), r#"[{"x":"01","x (3)":"2","x (2)":"3","Column 1":"4"}]"#);
    }
}
