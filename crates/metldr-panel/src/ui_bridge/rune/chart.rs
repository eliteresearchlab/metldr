//! Charts in the theme's own type and colours: an agent's chart, and one an answer writes as a
//! fenced block, drawn point by point as it streams.
use super::preferences::{Palette, Typography};
use ::rune::{El, Shape, canvas, col, el, row};

/// The most points one written chart draws; the rest are left out.
const MOST: usize = 40;
const LINE_HEIGHT: f32 = 120.0;

/// One value: its name, its size, and the value as it was written, with its unit.
pub(super) struct Point {
    pub label: String,
    pub value: f64,
    pub shown: String,
}

/// A chart an answer writes: a block fenced as `chart bar Title` (or `line`, `pie`), then one
/// `label | value` line a point. `None` when it is not one, so it shows as the text it is.
pub(super) fn written(info: &str, body: &str, typography: Typography, palette: &Palette) -> Option<El> {
    // Some models leave the fence bare and write its name on the first line.
    let (info, body) = if info.trim().is_empty() { body.split_once('\n')? } else { (info, body) };
    let rest = info.trim().strip_prefix("chart")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let (kind, title) = match rest.split_once(char::is_whitespace).unwrap_or((rest, "")) {
        ("bar", title) => ("bar", title),
        ("line", title) => ("line", title),
        ("pie", title) => ("pie", title),
        _ => ("bar", rest),
    };
    // A line still being written is not drawn, or its number would grow digit by digit.
    let whole = body.rsplit_once('\n').map_or("", |(whole, _)| whole);
    let points: Vec<Point> = whole.lines().filter_map(point).take(MOST).collect();
    if points.is_empty() && whole.lines().count() > 2 {
        return None;
    }
    let drawn = match kind {
        "line" if points.len() > 1 => line(&points, typography, palette),
        "pie" if points.iter().all(|p| p.value >= 0.0) && points.iter().any(|p| p.value > 0.0) => pie(&points, typography, palette),
        _ => bars(&points, typography, palette),
    };
    let title = title.trim().trim_matches(['"', '*']);
    let heading = typography.text(title).font(typography.font(13.0, 600.0)).color(palette.ink).wrap();
    Some(
        col()
            .w_full()
            .gap(12.0)
            .px(12.0)
            .py(12.0)
            .radius(8.0)
            .border(1.0, palette.line)
            .role("group")
            .label(format!("Chart: {title}"))
            .children((!title.is_empty()).then_some(heading))
            .child(drawn),
    )
}

/// `label | value` as a point; a heading, a rule or a line without a number is none.
fn point(line: &str) -> Option<Point> {
    let line = line.trim().trim_matches('|');
    let (label, shown) = line.rsplit_once('|').or_else(|| line.rsplit_once(": "))?;
    let (label, shown) = (label.trim(), shown.trim());
    let digits: String = shown.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '\u{2212}')).collect();
    let value: f64 = digits.replace('\u{2212}', "-").parse().ok()?;
    // 4.5M and 980K compare as amounts; a unit further on, such as 5 MB, is only shown.
    let scale = match shown.trim_start_matches(|c: char| !c.is_ascii_digit()).trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ',')) {
        "K" | "k" => 1e3,
        "M" => 1e6,
        "B" => 1e9,
        "T" => 1e12,
        _ => 1.0,
    };
    (!label.is_empty()).then(|| Point { label: label.to_owned(), value: value * scale, shown: shown.to_owned() })
}

fn number(typography: Typography, palette: &Palette, shown: &str) -> El {
    typography.text(shown).font(typography.font(12.0, 500.0).features("'tnum' 1")).color(palette.ink).selectable(true)
}

fn name(typography: Typography, palette: &Palette, label: &str) -> El {
    typography.text(label).font(typography.font(12.0, 400.0)).color(palette.ink_2).wrap_anywhere().selectable(true)
}

/// One bar under each name and value. Bars share a baseline; values below zero go left of it.
pub(super) fn bars(points: &[Point], typography: Typography, palette: &Palette) -> El {
    let (least, most) = points.iter().fold((0.0_f64, 0.0_f64), |(least, most), p| (least.min(p.value), most.max(p.value)));
    let part = |size: f64| el().w(0.0).h(8.0).grow((size / (most - least).max(f64::MIN_POSITIVE)) as f32);
    let bar = |p: &Point| {
        let (before, size) = if p.value < 0.0 { (p.value - least, -p.value) } else { (-least, p.value) };
        let fill = if p.value < 0.0 { palette.ink_3 } else { palette.accent };
        let words = row()
            .w_full()
            .gap(12.0)
            .child(name(typography, palette, &p.label).grow(1.0).shrink().min_w(0.0))
            .child(number(typography, palette, &p.shown));
        let marks = row()
            .w_full()
            .child(part(before))
            .child(part(size).min_w(if size > 0.0 { 2.0 } else { 0.0 }).radius(2.0).fill(fill))
            .child(part(most - least - before - size));
        col().w_full().gap(4.0).child(words).child(marks.a11y_hidden())
    };
    col().w_full().gap(10.0).children(points.iter().map(bar))
}

/// The run of values as a line, its highest and lowest on their gridlines and its first and last
/// names below.
fn line(points: &[Point], typography: Typography, palette: &Palette) -> El {
    let by = |a: &&Point, b: &&Point| a.value.total_cmp(&b.value);
    let (Some(low), Some(high), [first, .., last]) = (points.iter().min_by(by), points.iter().max_by(by), points) else {
        return bars(points, typography, palette);
    };
    let span = (high.value - low.value).max(f64::MIN_POSITIVE);
    // A gridline's width inside the box, so no stroke is cut at its edge.
    let y = |value: f64| 4.0 + (1.0 - (value - low.value) / span) as f32 * (LINE_HEIGHT - 8.0);
    let step = 1000.0 / (points.len() - 1) as f32;
    let path: Vec<[f32; 2]> = points.iter().enumerate().map(|(n, p)| [n as f32 * step, y(p.value)]).collect();
    let across = |at: f32| vec![[0.0, at], [1000.0, at]];
    let shape = Shape::new()
        .stroke(across(y(high.value)), 1.0, palette.line)
        .stroke(across(y(low.value)), 1.0, palette.line)
        .stroke(path, 2.0, palette.accent)
        .view_box(1000.0, LINE_HEIGHT);
    let label = points.iter().map(|p| format!("{} {}", p.label, p.shown)).collect::<Vec<_>>().join(", ");
    let scale = col().h(LINE_HEIGHT).justify_between().items_end().child(number(typography, palette, &high.shown)).child(number(typography, palette, &low.shown));
    let end = |p: &Point| typography.text(format!("{} {}", p.label, p.shown)).font(typography.font(12.0, 400.0)).color(palette.ink_2).single_line().truncate().shrink();
    let ends = row().w_full().justify_between().gap(12.0).child(end(first)).child(end(last));
    let plot = row().w_full().gap(8.0).child(canvas(shape).w(0.0).grow(1.0).h(LINE_HEIGHT).label(label)).child(scale);
    col().w_full().gap(6.0).child(plot).child(ends)
}

/// The slices of a whole from the top, clockwise, a line of the page between them, and beside them
/// each slice's colour, name and value.
pub(super) fn pie(points: &[Point], typography: Typography, palette: &Palette) -> El {
    let total: f64 = points.iter().map(|p| p.value).sum();
    let at = |angle: f64| [80.0 + 72.0 * angle.sin() as f32, 80.0 - 72.0 * angle.cos() as f32];
    let mut shape = Shape::new();
    let mut edges = Vec::new();
    let mut from = 0.0;
    for (index, p) in points.iter().enumerate().filter(|(_, p)| p.value > 0.0) {
        let angle = std::f64::consts::TAU * p.value / total;
        let steps = (angle / std::f64::consts::TAU * 64.0).ceil().max(1.0);
        // Half a turn at a time: a slice wider than that is not a simple shape from the centre.
        let arc = (0..=steps as usize).map(|n| at(from + angle * n as f64 / steps));
        shape = shape.fill([[80.0, 80.0]].into_iter().chain(arc).collect::<Vec<_>>(), palette.series(index));
        edges.push(at(from));
        from += angle;
    }
    if edges.len() > 1 {
        for edge in edges {
            shape = shape.stroke(vec![[80.0, 80.0], edge], 2.0, palette.surface);
        }
    }
    let entry = |(index, p): (usize, &Point)| {
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(el().size(10.0, 10.0).radius(2.0).fill(palette.series(index)))
            .child(name(typography, palette, &p.label).grow(1.0).shrink().min_w(0.0))
            .child(number(typography, palette, &p.shown))
    };
    let names = col().grow(1.0).min_w(160.0).gap(6.0).children(points.iter().enumerate().map(entry));
    row().w_full().flex_wrap().items_center().gap(16.0).child(canvas(shape).size(160.0, 160.0).a11y_hidden()).child(names)
}

#[cfg(test)]
mod tests {
    use super::point;

    #[test]
    fn a_written_line_is_a_point_when_it_holds_a_number() {
        let read = |line: &str| point(line).map(|p| (p.label, p.value, p.shown));
        assert_eq!(read("| North | 1,200 |"), Some(("North".into(), 1200.0, "1,200".into())));
        assert_eq!(read("Loss: -$4.5M"), Some(("Loss".into(), -4_500_000.0, "-$4.5M".into())));
        assert_eq!(read("Share | 17%").map(|p| p.1), Some(17.0));
        assert!(["| - | - |", "Region | Units", "17", " | 5"].iter().all(|line| read(line).is_none()));
    }
}
