//! Hidden semantic DOM mirror for the browser shell: headings, text runs with inline links, and
//! buttons positioned over the canvas so assistive tech and browser Find-in-page see the scene.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
use crate::el::Checked;
use std::hash::{Hash, Hasher};


use super::*;

#[derive(Default)]
pub(crate) struct A11yMirror {
    commits: u64,
    viewport: (u32, u32),
    scroll_digest: u64,
    /// The drawn boxes at the last sync, and as the last frame left them: a glide or entrance
    /// moves boxes without a commit, so the mirror follows once they stop.
    drawn_digest: u64,
    drawn_seen: u64,
    json: String,
    /// Each item the bridge last received, in order: its key's hash and its JSON. An item that
    /// comes out the same is sent as its index there, and the bridge keeps the element it has.
    sent: Vec<(u64, Box<[u8]>)>,
}

impl A11yMirror {
    /// Drawn boxes moved since the last sync: one more frame tells whether they stopped.
    pub(crate) fn unsettled(&self) -> bool {
        self.drawn_seen != self.drawn_digest
    }

    /// Forgets what the bridge holds, so the next sync sends every item in full.
    pub(crate) fn resync(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct A11yItem<'a> {
    pub kind: A11yKind,
    pub path: &'a str,
    pub parent: Option<&'a str>,
    /// `[x, y, w, h]` in viewport points (CSS pixels).
    pub rect: [f32; 4],
    pub font_size: f32,
    pub text: String,
    pub runs: Vec<A11yRun>,
    /// The paths of the elements it controls and the one active inside it, if any.
    pub relate: Option<Box<Relations>>,
}

/// An item's relations to other mirror elements, by path (ARIA `aria-controls`,
/// `aria-activedescendant`).
#[derive(Debug, PartialEq)]
pub(crate) struct Relations {
    pub controls: Option<String>,
    pub active: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum A11yKind {
    Text,
    Status,
    Alert,
    Heading(u32),
    Button(Box<ControlSemantics>),
    Input(Box<InputSemantics>),
    Table,
    Row,
    ColumnHeader,
    Cell,
    Group,
    Article,
    /// A named scroll region (`El::scroll_stop`); `true` while it is a Tab stop.
    Region(bool),
    /// A list of options (`role("listbox")`), named by its label.
    Listbox,
    /// A row of tabs (`role("tablist")`), named by its label.
    Tablist,
    /// A row of controls that is one Tab stop (`role("toolbar")`), named by its label.
    Toolbar,
    /// A progress bar or meter (`role("progressbar")`, `role("meter")`) and its number.
    Range(Box<RangeSemantics>),
    /// The content a selected tab shows (`role("tabpanel")`), named by its label.
    Tabpanel,
    /// A plain container another element names (`El::controls`, `El::active_descendant`), so the
    /// name has an element to point at.
    Box,
}

/// A pressable control's ARIA role and state, so the mirror button reads as what it is: a
/// toggle that says pressed, a menu item radio that says checked, a tab that says selected, a
/// button that says unavailable or busy.
#[derive(Debug, PartialEq)]
pub(crate) struct ControlSemantics {
    /// The ARIA role when it isn't a plain button.
    role: Option<&'static str>,
    expanded: Option<bool>,
    /// `aria-checked`, or `aria-pressed` for a toggle button (no role).
    checked: Option<Checked>,
    /// `aria-selected` for tabs and options.
    selected: Option<bool>,
    disabled: bool,
    busy: bool,
    popup: Option<&'static str>,
}

/// The mirror's ARIA role for a pressable element's Rune role.
fn control_role(role: &str) -> Option<&'static str> {
    Some(match role {
        "checkbox" => "checkbox",
        "switch" => "switch",
        "radio" | "segment" => "radio",
        "menuitem" => "menuitem",
        "menuitemcheckbox" => "menuitemcheckbox",
        "menuitemradio" => "menuitemradio",
        "tab" => "tab",
        "option" => "option",
        "treeitem" => "treeitem",
        "combobox" => "combobox",
        _ => return None,
    })
}

/// A progress bar's or meter's role, number and range, and the words for the number.
#[derive(Debug, PartialEq)]
pub(crate) struct RangeSemantics {
    role: &'static str,
    /// None while a progress bar can't say how far along it is.
    now: Option<f64>,
    min: f64,
    max: f64,
    text: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct InputSemantics {
    /// Set for an input that opens a list of suggestions (`role("combobox")`): whether it is open
    /// and the kind of popup it opens.
    combobox: Option<(bool, &'static str)>,
    name: String,
    placeholder: String,
    description: String,
    multiline: bool,
    read_only: bool,
    disabled: bool,
    invalid: bool,
    value: InputValue,
}

#[derive(Debug, PartialEq)]
enum InputValue {
    Plain(String),
    Secure,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct A11yRun {
    pub text: String,
    pub href: Option<String>,
    pub path: Option<String>,
    pub link: Option<usize>,
}

impl A11yKind {
    /// The mirror's name for a kind the bridge draws as a container holding its content, or
    /// None for a leaf. The match is exhaustive, so a new kind has to say which it is, and the
    /// bridge reads the answer (`g`) instead of keeping a list of its own.
    fn group(&self) -> Option<&'static str> {
        match self {
            A11yKind::Table => Some("table"),
            A11yKind::Row => Some("row"),
            A11yKind::ColumnHeader => Some("columnheader"),
            A11yKind::Cell => Some("cell"),
            A11yKind::Group => Some("group"),
            A11yKind::Article => Some("article"),
            A11yKind::Region(_) => Some("region"),
            A11yKind::Box => Some("box"),
            A11yKind::Listbox => Some("listbox"),
            A11yKind::Tablist => Some("tablist"),
            A11yKind::Toolbar => Some("toolbar"),
            A11yKind::Tabpanel => Some("tabpanel"),
            A11yKind::Text
            | A11yKind::Status
            | A11yKind::Alert
            | A11yKind::Heading(_)
            | A11yKind::Button(_)
            | A11yKind::Input(_)
            | A11yKind::Range(_) => None,
        }
    }
    /// Whether text and controls inside it name it as their parent; a table and its rows leave
    /// that to their cells.
    fn holds_content(&self) -> bool {
        self.group().is_some() && !matches!(self, A11yKind::Table | A11yKind::Row)
    }
}

impl A11yItem<'_> {
    /// The bridge's key for the item's element, hashed: its tag and path, so a path that is
    /// both a box and a control keeps two elements.
    fn key_hash(&self) -> u64 {
        let tag = match &self.kind {
            kind if kind.group().is_some() => 0,
            A11yKind::Input(_) => 1,
            A11yKind::Range(_) => 2,
            A11yKind::Button(_) => 3,
            A11yKind::Heading(level) => 4 + (*level).max(1),
            _ => u32::MAX,
        };
        let mut h = rustc_hash::FxHasher::default();
        tag.hash(&mut h);
        self.path.hash(&mut h);
        h.finish()
    }

    /// Writes the item as one JSON object onto `out`. Keys are literals, and strings and
    /// numbers go through serde_json's writer, so the escaping is its own; nothing is built
    /// in between.
    fn write_json(&self, out: &mut Vec<u8>) {
        let mut o = Obj::open(out);
        let group = self.kind.group();
        let plain = group.or(match &self.kind {
            A11yKind::Text => Some("text"),
            A11yKind::Status => Some("status"),
            A11yKind::Alert => Some("alert"),
            _ => None,
        });
        if let Some(kind) = plain {
            o.field("k", kind);
        }
        if group.is_some() {
            o.field("g", &true);
        }
        if let Some(relate) = &self.relate {
            if let Some(path) = &relate.controls {
                o.field("ctl", path);
            }
            if let Some(path) = &relate.active {
                o.field("ad", path);
            }
        }
        match &self.kind {
            A11yKind::Region(true) => o.field("focus", &true),
            A11yKind::Heading(level) => {
                o.field("k", "heading");
                o.field("l", level);
            }
            A11yKind::Button(control) => {
                o.field("k", "button");
                if let Some(role) = control.role {
                    o.field("role", role);
                }
                if let Some(expanded) = control.expanded {
                    o.field("x", &expanded);
                }
                if let Some(checked) = control.checked {
                    o.field("c", match checked {
                        Checked::True => "true",
                        Checked::False => "false",
                        Checked::Mixed => "mixed",
                    });
                }
                if let Some(selected) = control.selected {
                    o.field("sel", &selected);
                }
                if control.disabled {
                    o.field("d", &true);
                }
                if control.busy {
                    o.field("b", &true);
                }
                if let Some(popup) = control.popup {
                    o.field("popup", popup);
                }
            }
            A11yKind::Range(range) => {
                o.field("k", "range");
                o.field("role", range.role);
                o.field("vmin", &range.min);
                o.field("vmax", &range.max);
                if let Some(now) = range.now {
                    o.field("vn", &now);
                }
                if let Some(text) = &range.text {
                    o.field("vt", text);
                }
            }
            A11yKind::Input(input) => {
                o.field("k", "input");
                if let Some((expanded, popup)) = input.combobox {
                    o.field("role", "combobox");
                    o.field("x", &expanded);
                    o.field("popup", popup);
                }
                o.field("name", &input.name);
                o.field("placeholder", &input.placeholder);
                o.field("description", &input.description);
                o.field("multiline", &input.multiline);
                o.field("readOnly", &input.read_only);
                o.field("disabled", &input.disabled);
                o.field("invalid", &input.invalid);
                match &input.value {
                    InputValue::Plain(value) => {
                        o.field("secure", &false);
                        o.field("value", value);
                    }
                    InputValue::Secure => o.field("secure", &true),
                }
            }
            _ => {}
        }
        o.field("p", &self.path);
        if let Some(parent) = &self.parent {
            o.field("parent", parent);
        }
        o.field("r", &self.rect);
        if self.font_size != 0.0 {
            o.field("s", &self.font_size);
        }
        if !self.text.is_empty() {
            o.field("t", &self.text);
        }
        if !self.runs.is_empty() {
            o.key("u");
            o.out.push(b'[');
            for (i, r) in self.runs.iter().enumerate() {
                if i > 0 {
                    o.out.push(b',');
                }
                let mut ro = Obj::open(o.out);
                ro.field("t", &r.text);
                if let Some(h) = &r.href {
                    ro.field("h", h);
                }
                if let Some(p) = &r.path {
                    ro.field("p", p);
                }
                if let Some(i) = r.link {
                    ro.field("i", &i);
                }
                ro.close();
            }
            o.out.push(b']');
        }
        o.close();
    }
}

/// One JSON object being written: `field` adds `"key":value`, `close` ends it.
struct Obj<'a> {
    out: &'a mut Vec<u8>,
    first: bool,
}

impl<'a> Obj<'a> {
    fn open(out: &'a mut Vec<u8>) -> Self {
        out.push(b'{');
        Obj { out, first: true }
    }
    fn key(&mut self, key: &str) {
        if !std::mem::take(&mut self.first) {
            self.out.push(b',');
        }
        self.out.push(b'"');
        self.out.extend_from_slice(key.as_bytes());
        self.out.extend_from_slice(b"\":");
    }
    fn field<T: serde::Serialize + ?Sized>(&mut self, key: &str, value: &T) {
        self.key(key);
        // Writing into a Vec cannot fail, and every value here serializes.
        let _ = serde_json::to_writer(&mut *self.out, value);
    }
    fn close(self) {
        self.out.push(b'}');
    }
}

/// The mirror's items as one JSON array.
fn items_json(items: &[A11yItem<'_>]) -> String {
    let mut out = Vec::with_capacity(items.len() * 128);
    out.push(b'[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        item.write_json(&mut out);
    }
    out.push(b']');
    // serde_json writes UTF-8 and every literal here is ASCII.
    String::from_utf8(out).unwrap_or_else(|_| "[]".into())
}

/// Writes `n` in decimal.
fn push_decimal(out: &mut Vec<u8>, mut n: usize) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[at..]);
}

fn round1(v: f32) -> f32 {
    (v * 10.0).round() / 10.0
}

fn rect4(b: [f32; 4]) -> [f32; 4] {
    [
        round1(b[0]),
        round1(b[1]),
        round1((b[2] - b[0]).max(0.0)),
        round1((b[3] - b[1]).max(0.0)),
    ]
}

fn clean_slice(spec: &crate::el::TextSpec, a: usize, b: usize) -> String {
    let a = a.min(spec.content.len());
    let b = b.min(spec.content.len()).max(a);
    if spec.uncopied.is_empty() {
        return spec.content[a..b].to_owned();
    }
    let mut out = String::with_capacity(b - a);
    let mut cur = a;
    for &(ua, ub) in &spec.uncopied {
        let (ua, ub) = (ua as usize, ub as usize);
        if ub <= cur || ua >= b {
            continue;
        }
        let stop = ua.max(cur).min(b);
        if cur < stop {
            out.push_str(&spec.content[cur..stop]);
        }
        cur = ub.min(b);
    }
    if cur < b {
        out.push_str(&spec.content[cur..b]);
    }
    out
}

fn text_runs(path: &str, spec: &crate::el::TextSpec) -> Vec<A11yRun> {
    if spec.links.is_empty() {
        let t = clean_slice(spec, 0, spec.content.len());
        return if t.is_empty() {
            Vec::new()
        } else {
            vec![A11yRun {
                text: t,
                href: None,
                path: None,
                link: None,
            }]
        };
    }
    let mut out = Vec::new();
    let mut at = 0usize;
    for (idx, link) in spec.links.iter().enumerate() {
        let (la, lb) = (
            (link.start as usize).min(spec.content.len()),
            (link.end as usize).min(spec.content.len()),
        );
        if la > at {
            let before = clean_slice(spec, at, la);
            if !before.is_empty() {
                out.push(A11yRun {
                    text: before,
                    href: None,
                    path: None,
                    link: None,
                });
            }
        }
        if lb > la {
            let label = clean_slice(spec, la, lb);
            if !label.is_empty() {
                out.push(A11yRun {
                    text: label,
                    href: Some(link.id.clone()),
                    path: Some(path.to_owned()),
                    link: Some(idx),
                });
            }
        }
        at = at.max(lb);
    }
    if at < spec.content.len() {
        let tail = clean_slice(spec, at, spec.content.len());
        if !tail.is_empty() {
            out.push(A11yRun {
                text: tail,
                href: None,
                path: None,
                link: None,
            });
        }
    }
    out
}

/// Each key another element names, and its first node.
type Named<'a> = rustc_hash::FxHashMap<&'a str, Option<usize>>;

impl RuntimeCore {
    fn drawn_digest(&self) -> u64 {
        let mut h = rustc_hash::FxHasher::default();
        for d in &self.drawn {
            d.map(f32::to_bits).hash(&mut h);
        }
        h.finish()
    }

    fn scroll_digest(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut entries: Vec<_> = self
            .scrolls
            .iter()
            .map(|(id, s)| (id.0, s.offset.to_bits(), s.x.offset.to_bits()))
            .collect();
        entries.sort_unstable_by_key(|e| e.0);
        entries.hash(&mut h);
        h.finish()
    }

    /// Node `i`'s `El::controls` and `El::active_descendant` targets, from their keys (each named
    /// key's first node in `named`) to the paths the mirror names them by. A key with no element
    /// now relates to nothing.
    fn relations(&self, i: usize, named: &Named) -> Option<Box<Relations>> {
        let more = self.nodes[i].a11y.more.as_deref()?;
        let path = |key: &Option<String>| {
            key.as_deref().and_then(|key| named.get(key).copied().flatten()).map(|j| self.nodes[j].path.clone())
        };
        let relate = Relations { controls: path(&more.controls), active: path(&more.active) };
        (relate.controls.is_some() || relate.active.is_some()).then(|| Box::new(relate))
    }

    /// Every node's subtree end in one pass: nodes are in tree order, so walking back from the
    /// last, each node's end is the furthest end among its children, without walking any
    /// node's ancestors.
    fn subtree_ends(&self) -> Vec<usize> {
        let mut ends: Vec<usize> = (1..=self.nodes.len()).collect();
        for j in (0..self.nodes.len()).rev() {
            if let Some(p) = self.nodes[j].parent {
                ends[p] = ends[p].max(ends[j]);
            }
        }
        ends
    }

    fn descendant_label(&self, root: usize, end: usize) -> String {
        let mut parts = Vec::new();
        for j in root..end {
            if !self.allowed(j) || self.subtree_exiting(j) || self.nodes[j].vis.opacity <= 0.01 {
                continue;
            }
            if let Some(lbl) = self.nodes[j]
                .label
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                parts.push(lbl.trim().to_owned());
                continue;
            }
            if let Some(spec) = self.nodes[j]
                .text
                .as_deref()
                .filter(|t| !t.redacted && self.nodes[j].input.is_none())
            {
                let s = clean_slice(spec, 0, spec.content.len());
                if !s.trim().is_empty() {
                    parts.push(s.trim().to_owned());
                }
            }
        }
        parts.join(" ")
    }

    /// Collect semantic DOM items for the current laid-out scene.
    pub fn a11y_json(&self) -> String {
        items_json(&self.web_a11y_items())
    }

    pub(crate) fn web_a11y_items(&self) -> Vec<A11yItem<'_>> {
        let mut out: Vec<A11yItem<'_>> = Vec::new();
        let mut last_flow_parent: Option<usize> = None;
        let mut groups: Vec<Option<usize>> = vec![None; self.nodes.len()];
        let ends = self.subtree_ends();
        // The elements another one names, each needing an element in the mirror to point at,
        // found in one pass over the keyed nodes rather than one scan of the tree per relation.
        let mut named: Named = self.nodes.iter()
            .filter_map(|n| n.a11y.more.as_deref())
            .flat_map(|more| [more.controls.as_deref(), more.active.as_deref()])
            .flatten()
            .map(|key| (key, None))
            .collect();
        if !named.is_empty() {
            for (j, n) in self.nodes.iter().enumerate() {
                if let Some(slot @ None) = n.key.as_deref().and_then(|key| named.get_mut(key)) {
                    *slot = Some(j);
                }
            }
        }
        let mut i = 0;
        while i < self.nodes.len() {
            let n = &self.nodes[i];
            let end = ends[i];
            let parent_group = n.parent.and_then(|parent| groups[parent]);
            groups[i] = parent_group;
            if self.subtree_exiting(i) || n.vis.opacity <= 0.01 || n.a11y.hidden {
                i = end;
                last_flow_parent = None;
                continue;
            }
            let global_status = n.a11y.global_status && n.role == "status" && !n.inert
                && n.input.is_none() && n.handlers.on_press.is_none()
                && n.text.as_deref().is_some_and(|t| !t.redacted && t.links.is_empty());
            if (!self.allowed(i) && !global_status) || matches!(n.role, "none" | "presentation") {
                i += 1;
                last_flow_parent = None;
                continue;
            }
            let b = self.drawn_box(i);
            let rect = rect4(b);
            let parent_kind = parent_group.map(|index| &out[index].kind);
            let group = if n.input.is_none() && n.handlers.on_press.is_none() {
                let labelled = n
                    .label
                    .as_deref()
                    .is_some_and(|label| !label.trim().is_empty());
                match (n.role, parent_kind) {
                    (
                        "table",
                        None
                        | Some(
                            A11yKind::Cell
                            | A11yKind::ColumnHeader
                            | A11yKind::Group
                            | A11yKind::Article
                            | A11yKind::Region(_)
                            | A11yKind::Tabpanel,
                        ),
                    ) => Some(A11yKind::Table),
                    (
                        "group",
                        None | Some(A11yKind::Cell | A11yKind::Group | A11yKind::Article | A11yKind::Region(_) | A11yKind::Tabpanel),
                    ) if labelled => Some(A11yKind::Group),
                    (
                        "article",
                        None | Some(A11yKind::Cell | A11yKind::Group | A11yKind::Article | A11yKind::Region(_) | A11yKind::Tabpanel),
                    ) => Some(A11yKind::Article),
                    ("region", _) if labelled => Some(A11yKind::Region(self.scroll_stop_live(i))),
                    ("listbox", _) => Some(A11yKind::Listbox),
                    ("tablist", _) => Some(A11yKind::Tablist),
                    ("toolbar", _) => Some(A11yKind::Toolbar),
                    ("tabpanel", _) if labelled => Some(A11yKind::Tabpanel),
                    ("row", Some(A11yKind::Table)) => Some(A11yKind::Row),
                    ("columnheader", Some(A11yKind::Row)) => Some(A11yKind::ColumnHeader),
                    ("cell", Some(A11yKind::Row)) => Some(A11yKind::Cell),
                    // A control another element names is already an element to point at.
                    _ if n.key.as_deref().is_some_and(|key| named.contains_key(key)) && n.role != "button" && control_role(n.role).is_none() => Some(A11yKind::Box),
                    _ => None,
                }
            } else {
                None
            };
            if group.is_none()
                && matches!(
                    n.role,
                    "table" | "row" | "columnheader" | "cell" | "article"
                )
            {
                groups[i] = None;
            }
            if let Some(kind) = group {
                let parent = parent_group.map(|index| out[index].path);
                groups[i] = Some(out.len());
                out.push(A11yItem {
                    kind,
                    path: &n.path,
                    parent,
                    rect,
                    font_size: 0.0,
                    text: n.label.clone().unwrap_or_default(),
                    runs: Vec::new(),
                    relate: self.relations(i, &named),
                });
                last_flow_parent = None;
            }
            let content_parent = groups[i]
                .filter(|&index| out[index].kind.holds_content())
                .map(|index| out[index].path);
            if let Some(input) = n.input.as_deref() {
                if rect[2] > 0.0 && rect[3] > 0.0 {
                    // Clip the mirror to the painted viewport, keeping even fully scrolled-out
                    // fields in the focus order so Tab can bring them back into view.
                    // A scroll viewport clips on device pixels. Snap the field's edges
                    // to that same grid before intersecting, even at fractional offsets.
                    let scale = self.env.scale;
                    let clip = self.screen_clip_of_parent(n.parent);
                    let field = b.map(|v| (v * scale).round());
                    let rect = rect4(intersect(field, clip).map(|v| v / scale));
                    let more = n.a11y.more.as_deref();
                    let name = n.label.as_deref().filter(|s| !s.trim().is_empty());
                    let help = n
                        .help
                        .as_deref()
                        .filter(|_| !n.help_cut || n.text_cut(self.env.scale))
                        .filter(|h| name.is_none_or(|name| !h.trim().starts_with(name.trim())));
                    out.push(A11yItem {
                        kind: A11yKind::Input(Box::new(InputSemantics {
                            combobox: (n.role == "combobox").then(|| (n.a11y.expanded.unwrap_or(false), n.a11y.has_popup.unwrap_or("listbox"))),
                            name: name.unwrap_or_default().to_owned(),
                            placeholder: input.placeholder.clone(),
                            description: more
                                .and_then(|m| m.description.as_deref())
                                .or(help)
                                .unwrap_or_default()
                                .to_owned(),
                            multiline: !input.single_line,
                            read_only: input.access.is_none() || more.is_some_and(|m| m.read_only),
                            disabled: n.a11y.disabled || n.inert,
                            invalid: more.is_some_and(|m| m.invalid),
                            value: if input.edit.is_secure() {
                                InputValue::Secure
                            } else {
                                InputValue::Plain(input.edit.text.clone())
                            },
                        })),
                        path: &n.path,
                        parent: content_parent,
                        rect,
                        font_size: n.text.as_deref().map_or(14.0, |t| round1(t.style.size)),
                        text: String::new(),
                        runs: Vec::new(),
                        relate: self.relations(i, &named),
                    });
                }
                i = end;
                last_flow_parent = None;
                continue;
            }
            if matches!(n.role, "progressbar" | "meter") && rect[2] > 0.0 && rect[3] > 0.0 {
                let more = n.a11y.more.as_deref();
                let range = more.and_then(|m| m.range);
                out.push(A11yItem {
                    kind: A11yKind::Range(Box::new(RangeSemantics {
                        role: if n.role == "meter" { "meter" } else { "progressbar" },
                        now: range.map(|r| r.value),
                        min: range.map_or(0.0, |r| r.min),
                        max: range.map_or(100.0, |r| r.max),
                        text: more.and_then(|m| m.value.clone()),
                    })),
                    path: &n.path,
                    parent: content_parent,
                    rect,
                    font_size: 0.0,
                    text: n.label.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| self.descendant_label(i, end)),
                    runs: Vec::new(),
                    relate: self.relations(i, &named),
                });
                i = end;
                last_flow_parent = None;
                continue;
            }
            // A control role counts without a press handler too: a disabled option or tab still
            // reads as one.
            let button_like = (n.role == "button"
                || control_role(n.role).is_some()
                || n.handlers.on_press.is_some())
                && !n.window_drag;
            // Only collapse a pressable container into one button when it doesn't wrap an entire
            // multi-block section with independent buttons inside.
            let nested_press = (i + 1..end).any(|j| {
                self.nodes[j].handlers.on_press.is_some() || self.nodes[j].role == "button"
            });
            if button_like && !nested_press && rect[2] > 0.0 && rect[3] > 0.0 {
                let label = n
                    .label
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| self.descendant_label(i, end));
                if !label.is_empty() {
                    out.push(A11yItem {
                        kind: A11yKind::Button(Box::new(ControlSemantics {
                            role: control_role(n.role),
                            expanded: n.a11y.expanded,
                            checked: n.a11y.checked.or_else(|| matches!(n.role, "radio" | "segment")
                                .then_some(if n.focus.selected { Checked::True } else { Checked::False })),
                            selected: matches!(n.role, "tab" | "option").then_some(n.focus.selected),
                            disabled: n.a11y.disabled || n.inert || n.a11y.more.as_deref().is_some_and(|m| m.unavailable),
                            busy: n.a11y.more.as_deref().is_some_and(|m| m.busy),
                            popup: n.a11y.has_popup,
                        })),
                        path: &n.path,
                        parent: content_parent,
                        rect,
                        font_size: 0.0,
                        text: label,
                        runs: Vec::new(),
                        relate: self.relations(i, &named),
                    });
                    i = end;
                    last_flow_parent = None;
                    continue;
                }
            }
            if let Some(spec) = n
                .text
                .as_deref()
                .filter(|t| !t.redacted && rect[2] > 0.0 && rect[3] > 0.0)
            {
                let runs = text_runs(&n.path, spec);
                // Mount live regions before their first announcement.
                if !runs.is_empty() || matches!(n.role, "status" | "alert") {
                    let semantic_text = matches!(n.role, "heading" | "status" | "alert");
                    // Flowed word-by-word paragraphs (`pr_chips::flow`) put sibling words (or 1-word
                    // wrapper rows) inside one flex-wrap line row: merge consecutive inline text runs
                    // sharing that flow container so screen readers and Find-in-page see whole sentences.
                    let flow_group = n.parent.and_then(|p| {
                        if self.nodes[p].key.as_deref().is_none()
                            && self.nodes[p].parent.is_some()
                            && self.nodes[i]
                                .key
                                .as_deref()
                                .is_some_and(|k| k.starts_with("flow-"))
                        {
                            self.nodes[p].parent
                        } else if self.nodes[i]
                            .key
                            .as_deref()
                            .is_some_and(|k| k.starts_with("flow-"))
                        {
                            Some(p)
                        } else {
                            None
                        }
                    });
                    if !semantic_text
                        && flow_group.is_some()
                        && flow_group == last_flow_parent
                        && let Some(prev) = out
                            .last_mut()
                            .filter(|it| it.kind == A11yKind::Text && it.parent == content_parent)
                    {
                        let px1 = prev.rect[0] + prev.rect[2];
                        let py1 = prev.rect[1] + prev.rect[3];
                        let nx0 = prev.rect[0].min(rect[0]);
                        let ny0 = prev.rect[1].min(rect[1]);
                        let nx1 = px1.max(rect[0] + rect[2]);
                        let ny1 = py1.max(rect[1] + rect[3]);
                        prev.rect = [nx0, ny0, round1(nx1 - nx0), round1(ny1 - ny0)];
                        let needs_space = prev
                            .runs
                            .last()
                            .is_some_and(|r| !r.text.ends_with(char::is_whitespace))
                            && runs.first().is_some_and(|r| {
                                !r.text.starts_with(char::is_whitespace)
                                    && !r.text.starts_with([')', ']', '.', ',', ';', ':'])
                            });
                        if needs_space {
                            if let Some(last) = prev.runs.last_mut().filter(|r| r.href.is_none()) {
                                last.text.push(' ');
                            } else {
                                prev.runs.push(A11yRun {
                                    text: " ".into(),
                                    href: None,
                                    path: None,
                                    link: None,
                                });
                            }
                        }
                        if runs.len() == 1
                            && runs[0].href.is_none()
                            && let Some(last) = prev.runs.last_mut().filter(|r| r.href.is_none())
                        {
                            last.text.push_str(&runs[0].text);
                        } else {
                            prev.runs.extend(runs);
                        }
                        i += 1;
                        continue;
                    }
                    let (plain, rich_runs) =
                        if runs.len() == 1 && runs[0].href.is_none() && flow_group.is_none() {
                            (runs.into_iter().next().unwrap().text, Vec::new())
                        } else {
                            (String::new(), runs)
                        };
                    out.push(A11yItem {
                        kind: match n.role {
                            "heading" => A11yKind::Heading(n.a11y.level.unwrap_or(2).clamp(1, 6)),
                            "status" => A11yKind::Status,
                            "alert" => A11yKind::Alert,
                            _ => A11yKind::Text,
                        },
                        path: &n.path,
                        parent: content_parent,
                        rect,
                        font_size: round1(spec.style.size),
                        text: plain,
                        runs: rich_runs,
                        relate: self.relations(i, &named),
                    });
                    last_flow_parent = if semantic_text { None } else { flow_group };
                }
            } else if n.role == "heading"
                && let Some(lbl) = n.label.clone().filter(|s| !s.trim().is_empty())
            {
                out.push(A11yItem {
                    kind: A11yKind::Heading(n.a11y.level.unwrap_or(2).clamp(1, 6)),
                    path: &n.path,
                    parent: content_parent,
                    rect,
                    font_size: 16.0,
                    text: lbl,
                    runs: Vec::new(),
                    relate: self.relations(i, &named),
                });
                last_flow_parent = None;
            }
            i += 1;
        }
        out
    }

    /// Returns updated JSON only when layout commits, viewport or scroll positions changed.
    pub(crate) fn web_a11y<'a>(&self, mirror: &'a mut A11yMirror) -> Option<&'a str> {
        let vp = (self.viewport.0.to_bits(), self.viewport.1.to_bits());
        let sd = self.scroll_digest();
        let dd = self.drawn_digest();
        let settled = dd != mirror.drawn_digest && dd == mirror.drawn_seen;
        mirror.drawn_seen = dd;
        if mirror.commits == self.commits
            && mirror.viewport == vp
            && mirror.scroll_digest == sd
            && !settled
            && !mirror.json.is_empty()
        {
            return None;
        }
        mirror.commits = self.commits;
        mirror.viewport = vp;
        mirror.scroll_digest = sd;
        mirror.drawn_digest = dd;
        let items = self.web_a11y_items();
        let mut prev = std::mem::take(&mut mirror.sent);
        // Where each previous key sat, built only once the order no longer lines up.
        let mut index: Option<HashMap<u64, usize>> = None;
        let mut sent = Vec::with_capacity(items.len());
        let mut changed = items.len() != prev.len();
        let mut out = Vec::with_capacity(items.len() * 24);
        let mut item_json = Vec::new();
        out.push(b'[');
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            let key = item.key_hash();
            item_json.clear();
            item.write_json(&mut item_json);
            let at = if prev.get(i).is_some_and(|p| p.0 == key) {
                Some(i)
            } else {
                changed = true;
                index
                    .get_or_insert_with(|| prev.iter().enumerate().map(|(j, p)| (p.0, j)).collect())
                    .get(&key)
                    .copied()
            };
            let json = match at {
                Some(j) if *prev[j].1 == *item_json => {
                    out.extend_from_slice(b"{\"same\":");
                    push_decimal(&mut out, j);
                    out.push(b'}');
                    std::mem::take(&mut prev[j].1)
                }
                _ => {
                    changed = true;
                    out.extend_from_slice(&item_json);
                    item_json.as_slice().into()
                }
            };
            sent.push((key, json));
        }
        out.push(b']');
        mirror.sent = sent;
        if !changed && !mirror.json.is_empty() {
            return None;
        }
        // serde_json writes UTF-8 and every literal here is ASCII.
        mirror.json = String::from_utf8(out).unwrap_or_else(|_| "[]".into());
        Some(&mirror.json)
    }

    /// Dispatches assistive-tech activation of a mirrored button or inline link.
    pub(crate) fn web_a11y_action(&mut self, event: &serde_json::Value) -> bool {
        let Some(path) = event["path"].as_str() else {
            return false;
        };
        match event["kind"].as_str() {
            Some("a11y_focus") => {
                let Some(i) = self.live(path) else {
                    return false;
                };
                let n = &self.nodes[i];
                let hidden = std::iter::successors(Some(i), |&j| self.nodes[j].parent)
                    .any(|j| self.nodes[j].a11y.hidden);
                if n.input.is_none()
                    || hidden
                    || n.a11y.disabled
                    || !self.can_focus(i)
                    || matches!(n.role, "none" | "presentation")
                {
                    return false;
                }
                self.a11y_action(&accesskit::ActionRequest {
                    action: accesskit::Action::Focus,
                    target_tree: accesskit::TreeId::ROOT,
                    target_node: super::a11y_tree::element_id(n.id),
                    data: None,
                })
            }
            Some("a11y_press") => {
                let Some(i) = self.live(path) else {
                    return false;
                };
                if self.nodes[i].handlers.on_press.is_none() {
                    return false;
                }
                self.queue.push(Action::Press(
                    path.to_owned(),
                    crate::PointerButton::Primary,
                ));
                true
            }
            Some("a11y_link") => {
                let Some(k) = event["link"].as_u64().and_then(|n| usize::try_from(n).ok()) else {
                    return false;
                };
                let Some(i) = self.live(path) else {
                    return false;
                };
                if self.nodes[i]
                    .text
                    .as_ref()
                    .is_none_or(|t| k >= t.links.len())
                {
                    return false;
                }
                self.queue.push(Action::Link(path.to_owned(), k));
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// An entrance or glide moves drawn boxes with no commit. The mirror waits for them to stop,
    /// then sends where they came to rest, so its buttons sit over the drawn ones.
    #[test]
    fn the_mirror_follows_boxes_that_move_without_a_commit() {
        fn view(_: &(), _: &mut Cx<()>) -> El {
            crate::col().child(crate::text("Approve").key("approve").role("button").label("Approve").on_press(|_: &mut ()| {}))
        }
        let mut rt = Runtime::new((), view, (360.0, 640.0), Env::default());
        rt.frame(0.0);
        let mut mirror = A11yMirror::default();
        let first = rt.web_a11y(&mut mirror).expect("initial tree").to_owned();
        for d in &mut rt.core.drawn { d[1] += 37.0; }
        assert!(rt.web_a11y(&mut mirror).is_none(), "a box still moving is not sent");
        assert!(mirror.unsettled(), "a moving box asks for one more frame");
        let rested = rt.web_a11y(&mut mirror).expect("a box at rest is sent").to_owned();
        assert!(!mirror.unsettled());
        assert_ne!(first, rested);
        assert!(rt.web_a11y(&mut mirror).is_none(), "a box at rest is sent once");
    }

    /// Every container the mirror draws reaches the bridge marked as one, so the bridge
    /// needs no list that a new role could miss (a listbox and then a toolbar each reached the
    /// page as plain text that way).
    #[test]
    fn every_container_reaches_the_bridge_as_a_group() {
        struct V;
        fn view(_: &V, _: &mut Cx<V>) -> El {
            let named = |role: &'static str| crate::col().role(role).label(role).size(100.0, 20.0)
                .child(crate::text("inside").size(60.0, 12.0));
            crate::col().w_full()
                .children(["group", "article", "region", "listbox", "tablist", "toolbar", "tabpanel"].map(named))
                .child(crate::col().role("table").label("t").child(crate::row().role("row")
                    .child(crate::text("h").role("columnheader").size(20.0, 12.0)))
                    .child(crate::row().role("row").child(crate::text("c").role("cell").size(20.0, 12.0))))
        }
        let mut rt = Runtime::new(V, view, (400.0, 600.0), Env::default());
        rt.frame(0.0);
        let items: Vec<Value> = serde_json::from_str(&rt.a11y_json()).unwrap();
        for role in ["group", "article", "region", "listbox", "tablist", "toolbar", "tabpanel", "table", "row"] {
            let item = items.iter().find(|i| i["k"] == role).unwrap_or_else(|| panic!("no {role} in {items:?}"));
            assert_eq!(item["g"], true, "{role} must reach the bridge as a group");
        }
        assert!(items.iter().filter(|i| i["k"] == "text").all(|i| i.get("g").is_none()), "leaves are not groups");
    }

    /// Run with `--ignored`: one sync of a long chat's mirror while its last message streams.
    #[test]
    #[ignore]
    fn mirror_sync_cost() {
        struct Big(u32);
        fn view(s: &Big, _: &mut Cx<Big>) -> El {
            crate::col().key("root").w_full()
                .children((0..2000).map(|i| crate::text(if i == 1999 { format!("Streaming {}", "word ".repeat(s.0 as usize % 50)) } else { format!("Message {i} with a few words in it") }).key(format!("m{i}")).size(300.0, 12.3)))
                .children((0..200).map(|i| crate::row().key(format!("b{i}")).role("button").label(format!("Action {i}")).size(40.0, 20.5).on_press(|_: &mut Big| {})))
        }
        let mut rt = Runtime::new(Big(0), view, (400.0, 30000.0), Env::default());
        let mut mirror = A11yMirror::default();
        rt.frame(0.0);
        let _ = rt.web_a11y(&mut mirror);
        let mut times = Vec::new();
        for k in 1..61 {
            rt.state.0 = k;
            rt.invalidate();
            rt.frame(0.0);
            let t = std::time::Instant::now();
            let bytes = std::hint::black_box(rt.web_a11y(&mut mirror).map_or(0, str::len));
            times.push((t.elapsed().as_secs_f64(), bytes));
        }
        times.sort_by(|a, b| a.0.total_cmp(&b.0));
        eprintln!("mirror sync: {:.3} ms, {} bytes", times[30].0 * 1e3, times[30].1);
    }
    use serde_json::json;

    #[test]
    fn fields_keep_names_focus_and_secrets_with_live_semantics() {
        struct Fields {
            edits: [crate::TextEdit; 6],
            recipient_name: String,
            hidden: bool,
        }
        fn view(state: &Fields, _: &mut Cx<Fields>) -> El {
            let input = |index: usize, key: &str, name: &str| {
                crate::text_input(&state.edits[index], crate::tok::type_::BODY)
                    .key(key)
                    .label(name)
                    .w(240.0)
                    .h(36.0)
            };
            let hidden = input(5, "hideable", "Hideable").on_edit(|s: &mut Fields| &mut s.edits[5]);
            let mut section = crate::col().child(hidden);
            if state.hidden {
                section = section.a11y_hidden();
            }
            crate::col()
                .role("presentation")
                .child(input(0, "prompt", "Prompt").on_edit(|s: &mut Fields| &mut s.edits[0]))
                .child(
                    input(1, "recipient", &state.recipient_name)
                        .single_line()
                        .invalid(true)
                        .on_edit(|s: &mut Fields| &mut s.edits[1]),
                )
                .child(input(2, "secret", "API token").on_edit(|s: &mut Fields| &mut s.edits[2]))
                .child(input(3, "saved", "Saved value"))
                .child(
                    input(4, "disabled", "Unavailable")
                        .on_edit(|s: &mut Fields| &mut s.edits[4])
                        .disabled(true),
                )
                .child(section)
        }
        let mut edits = std::array::from_fn(|i| crate::TextEdit::new(format!("value-{i}")));
        edits[2].set_secure(true);
        let mut rt = Runtime::new(
            Fields {
                edits,
                recipient_name: "Recipient".into(),
                hidden: false,
            },
            view,
            (480.0, 640.0),
            Env::default(),
        );
        rt.frame(0.0);
        let mut cache = A11yMirror::default();
        let first = rt.web_a11y(&mut cache).unwrap().to_owned();
        let fields: Vec<Value> = serde_json::from_str(&first).unwrap();
        assert_eq!(
            fields
                .iter()
                .map(|v| v["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "Prompt",
                "Recipient",
                "API token",
                "Saved value",
                "Unavailable",
                "Hideable"
            ]
        );
        assert_eq!(fields[0]["value"], "value-0");
        assert_eq!(fields[0]["multiline"], true);
        assert_eq!(fields[1]["multiline"], false);
        assert_eq!(fields[1]["invalid"], true);
        assert_eq!(fields[2]["secure"], true);
        assert!(fields[2].get("value").is_none());
        assert!(!first.contains("value-2"));
        assert_eq!(fields[3]["readOnly"], true);
        assert_eq!(fields[4]["disabled"], true);
        assert!(!rt.web_a11y_action(&json!({"kind":"a11y_focus", "path":fields[4]["p"]})));
        let mut context = crate::runtime::web_runtime::Mirror::default();
        for field in &fields[..2] {
            assert!(rt.web_a11y_action(&json!({"kind":"a11y_focus", "path":field["p"]})));
            rt.frame(0.0);
            assert!(rt.web_context(&mut context));
            assert_eq!(context.key, field["p"].as_str().unwrap());
            assert_eq!(context.text, field["value"].as_str().unwrap());
        }
        rt.state.recipient_name = "Reply recipient".into();
        rt.state.hidden = true;
        rt.invalidate();
        rt.frame(0.0);
        assert!(
            !rt.web_context(&mut context),
            "a label change need not resend edit context"
        );
        let updated = rt.web_a11y(&mut cache).unwrap();
        assert!(updated.contains("Reply recipient"));
        assert!(!updated.contains("Hideable"));
        assert!(!rt.web_a11y_action(&json!({"kind":"a11y_focus", "path":fields[5]["p"]})));
        assert_eq!(context.key, fields[1]["p"].as_str().unwrap());
    }

    #[test]
    fn mirrors_each_controls_role_and_state() {
        fn view(_: &(), _: &mut Cx<()>) -> El {
            let control = |key: &'static str, role: &'static str| crate::row().key(key).role(role).label(key).size(80.0, 20.0).on_press(|_: &mut ()| {});
            crate::col()
                .child(control("pressed", "toggle").checked(true))
                .child(control("model", "menuitemradio").checked(true))
                .child(control("chat", "tab").focus_selected(true))
                .child(control("dark", "segment").focus_selected(false))
                .child(crate::row().key("older").role("button").label("older").size(80.0, 20.0).disabled(true))
                .child(control("publish", "button").busy(true))
                .child(crate::row().key("files").role("option").label("files").size(80.0, 20.0).disabled(true))
        }
        let mut rt = Runtime::new((), view, (200.0, 200.0), Env::default());
        rt.frame(0.0);
        let items: Vec<Value> = serde_json::from_str(&rt.a11y_json()).unwrap();
        let item = |name: &str| items.iter().find(|i| i["t"] == name).unwrap().clone();
        let pressed = item("pressed");
        assert_eq!((pressed.get("role"), pressed["c"].as_str()), (None, Some("true")), "a toggle says pressed");
        assert_eq!((item("model")["role"].as_str(), item("model")["c"].as_str()), (Some("menuitemradio"), Some("true")));
        assert_eq!((item("chat")["role"].as_str(), item("chat")["sel"].as_bool()), (Some("tab"), Some(true)));
        assert_eq!((item("dark")["role"].as_str(), item("dark")["c"].as_str()), (Some("radio"), Some("false")));
        assert_eq!(item("older")["d"].as_bool(), Some(true), "a disabled button says so");
        assert_eq!((item("files")["role"].as_str(), item("files")["d"].as_bool()), (Some("option"), Some(true)), "a disabled option without a press handler stays an option");
        assert_eq!(item("publish")["b"].as_bool(), Some(true), "a busy button says so");
        assert!(item("publish").get("d").is_none());
    }

    #[test]
    fn mirrors_headings_inline_links_and_buttons_and_skips_idle_frames() {
        fn view(open: &(bool, usize), _: &mut Cx<(bool, usize)>) -> El {
            let mut body = crate::rich("Read spec for details.", vec![])
                .font(crate::tok::type_::BODY)
                .link(crate::Link::new(5..9, "https://example.com/spec"))
                .on_link(|s: &mut (bool, usize), _, _| s.1 += 1);
            body = body.selectable(true);
            let toggle = crate::row()
                .key("fold")
                .role("button")
                .label(if open.0 {
                    "Hide details"
                } else {
                    "Show details"
                })
                .expanded(open.0)
                .on_press(|s: &mut (bool, usize)| s.0 = !s.0)
                .child(crate::text("Details"));
            crate::col()
                .w_full()
                .gap(8.0)
                .child(
                    crate::text("Release notes")
                        .role("heading")
                        .level(1)
                        .font(crate::tok::type_::TITLE),
                )
                .child(body)
                .child(toggle)
        }
        let mut rt = Runtime::new((false, 0usize), view, (480.0, 320.0), Env::default());
        rt.frame(0.0);
        let mut mirror = A11yMirror::default();
        let first = rt.web_a11y(&mut mirror).expect("initial tree").to_owned();
        assert!(
            rt.web_a11y(&mut mirror).is_none(),
            "unchanged frame emits nothing"
        );

        let items = rt.web_a11y_items();
        assert_eq!(items.len(), 3);
        let json: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(
            (
                json[0]["k"].as_str(),
                json[0]["l"].as_u64(),
                json[0]["t"].as_str()
            ),
            (Some("heading"), Some(1), Some("Release notes"))
        );
        assert_eq!(json[1]["k"], "text");
        assert_eq!(items[1].runs.len(), 3);
        assert_eq!(
            (
                items[1].runs[1].text.as_str(),
                items[1].runs[1].href.as_deref()
            ),
            ("spec", Some("https://example.com/spec"))
        );
        assert_eq!(
            (
                json[2]["k"].as_str(),
                json[2]["t"].as_str(),
                json[2]["x"].as_bool()
            ),
            (Some("button"), Some("Show details"), Some(false))
        );

        let btn_path = items[2].path.to_owned();
        let link_path = items[1].path.to_owned();
        assert!(rt.web_a11y_action(&json!({"kind": "a11y_press", "path": btn_path})));
        rt.frame(0.0);
        assert!(rt.state.0);
        let updated = rt
            .web_a11y(&mut mirror)
            .expect("button flip updates expanded state");
        assert_ne!(first, updated);
        assert!(updated.contains("Hide details"));
        // Only the button changed: the heading and the text come as their places last time.
        let updated: Vec<Value> = serde_json::from_str(updated).unwrap();
        assert_eq!((updated[0]["same"].as_u64(), updated[1]["same"].as_u64()), (Some(0), Some(1)));
        assert_eq!((updated[2].get("same"), updated[2]["t"].as_str()), (None, Some("Hide details")));
        mirror.resync();
        let resent: Vec<Value> = serde_json::from_str(rt.web_a11y(&mut mirror).expect("a resync sends again")).unwrap();
        assert!(resent.iter().all(|i| i.get("same").is_none()), "a resync sends every item in full");

        assert!(rt.web_a11y_action(&json!({"kind": "a11y_link", "path": link_path, "link": 0})));
        rt.frame(0.0);
        assert_eq!(rt.state.1, 1);
    }

    #[test]
    fn table_mirror_preserves_semantic_parents() {
        fn view(_: &(), _: &mut Cx<()>) -> El {
            let header = crate::row()
                .role("row")
                .child(crate::text("Name").role("columnheader"));
            let row = crate::row()
                .role("row")
                .child(crate::text("Ada").role("cell"));
            crate::col()
                .role("table")
                .label("Results")
                .w_full()
                .children([header, row])
        }
        let mut rt = Runtime::new((), view, (480.0, 320.0), Env::default());
        rt.frame(0.0);
        let items = rt.web_a11y_items();
        let table = items
            .iter()
            .find(|item| item.kind == A11yKind::Table)
            .unwrap();
        assert_eq!(table.text, "Results");
        for item in items.iter().filter(|item| {
            matches!(
                item.kind,
                A11yKind::Row | A11yKind::ColumnHeader | A11yKind::Cell
            )
        }) {
            let parent = items
                .iter()
                .find(|parent| Some(&parent.path) == item.parent.as_ref())
                .unwrap();
            assert_eq!(
                parent.kind,
                if item.kind == A11yKind::Row {
                    A11yKind::Table
                } else {
                    A11yKind::Row
                }
            );
        }
        let press = json!({"kind":"a11y_press", "path":table.path});
        assert!(!rt.web_a11y_action(&press));
    }

    #[test]
    fn labelled_articles_and_groups_keep_their_text_inside() {
        fn view(_: &(), _: &mut Cx<()>) -> El {
            crate::col().w_full().children([
                crate::col()
                    .role("group")
                    .label("User message")
                    .child(crate::text("Find my notes")),
                crate::col()
                    .role("article")
                    .label("Assistant message")
                    .child(crate::text("Here they are")),
                crate::col().role("group").child(crate::text("Plain")),
            ])
        }
        let mut rt = Runtime::new((), view, (480.0, 320.0), Env::default());
        rt.frame(0.0);
        let items = rt.web_a11y_items();
        let inside = |kind: A11yKind, label: &str, text: &str| {
            let group = items.iter().find(|item| item.kind == kind).unwrap();
            assert_eq!(group.text, label);
            assert!(items.iter().any(|item| {
                item.kind == A11yKind::Text
                    && item.text == text
                    && item.parent.as_ref() == Some(&group.path)
            }));
        };
        inside(A11yKind::Group, "User message", "Find my notes");
        inside(A11yKind::Article, "Assistant message", "Here they are");
        assert_eq!(
            items
                .iter()
                .filter(|item| item.kind == A11yKind::Group)
                .count(),
            1
        );
        let plain = items.iter().find(|item| item.text == "Plain").unwrap();
        assert_eq!(plain.parent, None);
    }

    #[test]
    fn mac_meta_copy_and_select_all_work_on_selectable_text() {
        fn view(_: &(), _: &mut Cx<()>) -> El {
            crate::col()
                .key("doc")
                .selection_group(true)
                .child(
                    crate::text("First paragraph")
                        .key("p1")
                        .font(crate::tok::type_::BODY)
                        .selectable(true),
                )
                .child(
                    crate::text("Second paragraph")
                        .key("p2")
                        .font(crate::tok::type_::BODY)
                        .selectable(true),
                )
        }
        let mut rt = Runtime::new((), view, (400.0, 200.0), Env::default());
        let board = crate::clipboard::memory();
        rt.use_clipboard(&board);
        rt.frame(0.0);
        rt.pointer_down(12.0, 8.0);
        rt.pointer_up(12.0, 8.0);
        rt.frame(0.0);
        // Simulate macOS browser Meta+A (meta=true, ctrl=false) then Meta+C.
        rt.web_key(&json!({"kind":"key", "key":"a", "code":"KeyA", "meta":true, "ctrl":false, "shift":false, "alt":false}));
        rt.frame(0.0);
        assert_eq!(
            rt.copy_text().as_deref(),
            Some("First paragraph\nSecond paragraph")
        );
        rt.web_key(&json!({"kind":"key", "key":"c", "code":"KeyC", "meta":true, "ctrl":false, "shift":false, "alt":false}));
        rt.frame(0.0);
        crate::clipboard::flush_memory(&mut rt);
        assert_eq!(
            board.text().as_deref().map(String::as_str),
            Some("First paragraph\nSecond paragraph")
        );
    }
}
