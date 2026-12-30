//! The one source of colour for every Rune surface (docs: design/system.md).
//!
//! Components read roles from here and never write colour literals of their own.

use ::rune::{
    Anim, Color, Curve, El, Easing, Spring, SpringPair, TextStyle, Transition, Vec2,
    oklch, text,
};

/// Semantic colour roles for one theme.
#[derive(Clone, Copy)]
pub struct Palette {
    pub page: Color,
    pub canvas: Color,
    pub surface: Color,
    pub field: Color,
    pub hover: Color,
    pub hover_2: Color,
    pub ink: Color,
    pub ink_2: Color,
    pub ink_3: Color,
    pub line: Color,
    pub line_strong: Color,
    pub accent: Color,
    /// The accent as text: links. Its lightness is held where it reads on every ground.
    pub accent_ink: Color,
    pub green: Color,
    pub orange: Color,
    pub red: Color,
    /// The overlay a pressed control shows.
    pub press: Color,
    /// The overlay a pressed control with a solid accent fill shows.
    pub press_solid: Color,
    /// Text caret and selection in fields.
    pub selection: Color,
    pub light: bool,
    /// The theme's material: what its panels, keys, ground, type, caret and voices are made of.
    pub material: Material,
    /// A key's lip below it, and a module's lit top edge.
    pub lip: Color,
    pub highlight: Color,
    /// A legend on a key in the accent: near-white on a key darker than 0.8 lightness, ink on a
    /// lighter one (yellow), so it always reads.
    pub on_accent: Color,
    /// A molded theme's gray LCD: its glass from top to bottom and the dark print on it.
    pub glass: [Color; 3],
    pub print: Color,
    /// The dim laid over the page behind a modal sheet.
    pub scrim: Color,
    /// A tooltip's chip and its text.
    pub tooltip: Color,
    pub tooltip_ink: Color,
}

/// What a theme is made of.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Material {
    /// Plain fills and hairlines, no ground, no voices of its own.
    Flat,
    /// Modules shade from a lighter top with a lit top edge, and keys stand on a hard lip they
    /// sink onto when pressed, over a GPU dot grid.
    Molded,
    /// A dark HUD over scanlines, keys outlined by a lit hairline that glows, sharp corners,
    /// uppercase monospaced legends and synth voices.
    Neon,
    /// Warm panels over film grain, keys stamped on a hard dark shadow they press into,
    /// monospaced type, a terminal's block caret and wooden voices.
    Retro,
}

impl Palette {
    pub fn molded(&self) -> bool {
        self.material == Material::Molded
    }
    pub fn neon(&self) -> bool {
        self.material == Material::Neon
    }
    pub fn retro(&self) -> bool {
        self.material == Material::Retro
    }
    /// Any material of a theme's own: a ground under the canvas, mono type, a block caret, a
    /// primary send key and voices; a flat theme has none of these.
    pub fn crafted(&self) -> bool {
        self.material != Material::Flat
    }
}

pub type Lch = (f32, f32, f32);

/// `lch` with its chroma lowered until it fits sRGB, keeping its lightness and hue: a key colour
/// that reaches into P3 keeps its hue on an sRGB canvas instead of clipping toward another
/// (an orange-red clipped channel by channel turns red).
pub fn in_srgb((l, c, h): Lch) -> Lch {
    let fits = |c: f32| {
        let (a, b) = (c * h.to_radians().cos(), c * h.to_radians().sin());
        let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
        let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
        let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
        [
            4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_,
            -1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_,
            -0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_,
        ]
        .iter()
        .all(|v| (-1e-4..=1.0001).contains(v))
    };
    if fits(c) {
        return (l, c, h);
    }
    let (mut lo, mut hi) = (0.0, c);
    for _ in 0..20 {
        let mid = (lo + hi) / 2.0;
        if fits(mid) { lo = mid } else { hi = mid }
    }
    (l, lo, h)
}

/// One theme's roles as oklch triples, in the order of [`Palette`]'s first fifteen fields, then
/// the lip and highlight of molded material.
struct Ramp {
    page: Lch,
    canvas: Lch,
    surface: Lch,
    field: Lch,
    hover: Lch,
    hover_2: Lch,
    ink: Lch,
    ink_2: Lch,
    ink_3: Lch,
    line: Lch,
    line_strong: Lch,
    accent: Lch,
    green: Lch,
    orange: Lch,
    red: Lch,
    /// A key's lip and a module's lit top edge.
    lip: Lch,
    highlight: Lch,
    tooltip: Lch,
    tooltip_ink: Lch,
}

const LIGHT: Ramp = Ramp {
    page: (0.985, 0.001, 286.376),
    canvas: (0.961, 0.002, 247.84),
    surface: (1.0, 0.0, 0.0),
    field: (0.961, 0.001, 286.375),
    hover: (0.97, 0.002, 247.839),
    hover_2: (0.933, 0.003, 247.86),
    ink: (0.247, 0.006, 258.361),
    ink_2: (0.452, 0.01, 264.477),
    ink_3: (0.538, 0.009, 264.505),
    line: (0.946, 0.003, 264.542),
    line_strong: (0.912, 0.005, 258.326),
    accent: (0.626, 0.205, 254.947),
    green: (0.603, 0.155, 150.883),
    orange: (0.689, 0.179, 49.902),
    red: (0.56, 0.192, 23.042),
    lip: (0.912, 0.005, 258.326),
    highlight: (1.0, 0.0, 0.0),
    tooltip: (0.272, 0.008, 264.435),
    tooltip_ink: (0.976, 0.002, 247.839),
};

// 0.318 is a lightness, not an approximation of 1/π.
#[allow(clippy::approx_constant)]
const DARK: Ramp = Ramp {
    page: (0.209, 0.004, 264.477),
    canvas: (0.231, 0.004, 264.487),
    surface: (0.26, 0.006, 271.191),
    field: (0.293, 0.006, 271.223),
    hover: (0.289, 0.006, 271.22),
    hover_2: (0.318, 0.007, 274.747),
    ink: (0.964, 0.002, 247.839),
    ink_2: (0.77, 0.008, 260.731),
    ink_3: (0.665, 0.01, 264.484),
    line: (0.308, 0.006, 258.354),
    line_strong: (0.356, 0.007, 264.474),
    accent: (0.68, 0.173, 253.301),
    green: (0.705, 0.154, 153.814),
    orange: (0.746, 0.156, 55.642),
    red: (0.687, 0.18, 21.433),
    lip: (0.356, 0.007, 264.474),
    highlight: (0.26, 0.006, 271.191),
    tooltip: (0.182, 0.004, 264.459),
    tooltip_ink: (0.964, 0.002, 247.839),
};

const GRUVBOX: Ramp = Ramp {
    page: (0.24, 0.025, 75.0),
    canvas: (0.26, 0.025, 75.0),
    surface: (0.3, 0.03, 75.0),
    field: (0.33, 0.03, 75.0),
    hover: (0.33, 0.03, 75.0),
    hover_2: (0.36, 0.03, 75.0),
    ink: (0.91, 0.04, 85.0),
    ink_2: (0.79, 0.045, 80.0),
    ink_3: (0.7, 0.045, 80.0),
    line: (0.38, 0.03, 75.0),
    line_strong: (0.44, 0.035, 75.0),
    accent: (0.8, 0.15, 85.0),
    green: (0.72, 0.13, 125.0),
    orange: (0.72, 0.16, 55.0),
    red: (0.735, 0.15, 28.0),
    lip: (0.16, 0.02, 70.0),
    highlight: (0.3, 0.03, 75.0),
    tooltip: (0.18, 0.02, 70.0),
    tooltip_ink: (0.91, 0.04, 85.0),
};

/// Light molded panels: paper ground, metal modules, keys standing on their lips, and a black
/// key colour unless the user picks one.
const HARDWARE: Ramp = Ramp {
    page: (0.911, 0.007, 106.5),
    canvas: (0.951, 0.005, 106.5),
    surface: (0.978, 0.004, 106.5),
    field: (0.955, 0.004, 91.4),
    hover: (0.939, 0.007, 106.5),
    hover_2: (0.915, 0.005, 95.1),
    ink: (0.221, 0.004, 106.7),
    ink_2: (0.42, 0.01, 106.8),
    ink_3: (0.503, 0.009, 106.6),
    line: (0.862, 0.008, 106.6),
    line_strong: (0.831, 0.008, 106.6),
    accent: (0.24, 0.0, 0.0),
    green: (0.623, 0.149, 153.1),
    orange: (0.64, 0.31, 48.0),
    red: (0.525, 0.2, 25.0),
    lip: (0.797, 0.008, 106.6),
    highlight: (1.0, 0.0, 0.0),
    tooltip: (0.221, 0.004, 106.7),
    tooltip_ink: (0.978, 0.004, 106.5),
};

const CYBERPUNK: Ramp = Ramp {
    page: (0.17, 0.045, 290.0),
    canvas: (0.19, 0.045, 290.0),
    surface: (0.23, 0.06, 290.0),
    field: (0.26, 0.06, 290.0),
    hover: (0.26, 0.06, 290.0),
    hover_2: (0.29, 0.06, 290.0),
    ink: (0.94, 0.04, 195.0),
    ink_2: (0.78, 0.07, 195.0),
    ink_3: (0.64, 0.07, 290.0),
    line: (0.31, 0.06, 290.0),
    line_strong: (0.37, 0.07, 290.0),
    accent: (0.82, 0.14, 195.0),
    green: (0.8, 0.18, 150.0),
    orange: (0.76, 0.17, 60.0),
    red: (0.68, 0.24, 15.0),
    lip: (0.37, 0.07, 290.0),
    highlight: (0.23, 0.06, 290.0),
    tooltip: (0.12, 0.04, 290.0),
    tooltip_ink: (0.94, 0.04, 195.0),
};

impl Palette {
    pub fn for_theme(theme: &str) -> Self {
        Self::with_key(theme, None)
    }

    /// The palette for `theme`; a molded theme's keys take `key` (OKLCH) in place of its own.
    pub fn with_key(theme: &str, key: Option<Lch>) -> Self {
        let ramp = match theme {
            "light" => &LIGHT,
            "gruvbox" => &GRUVBOX,
            "cyberpunk" => &CYBERPUNK,
            "hardware" => &HARDWARE,
            _ => &DARK,
        };
        let c = |(l, c, h): Lch| oklch(l, c, h);
        let molded = std::ptr::eq(ramp, &HARDWARE);
        let light = std::ptr::eq(ramp, &LIGHT) || molded;
        let accent = key.filter(|_| molded).unwrap_or(ramp.accent);
        Self {
            page: c(ramp.page),
            canvas: c(ramp.canvas),
            surface: c(ramp.surface),
            field: c(ramp.field),
            hover: c(ramp.hover),
            hover_2: c(ramp.hover_2),
            ink: c(ramp.ink),
            ink_2: c(ramp.ink_2),
            ink_3: c(ramp.ink_3),
            line: c(ramp.line),
            line_strong: c(ramp.line_strong),
            accent: c(accent),
            accent_ink: c((if light { accent.0.min(0.52) } else { accent.0.max(0.67) }, accent.1, accent.2)),
            green: c(ramp.green),
            orange: c(ramp.orange),
            red: c(ramp.red),
            // A neutral overlay that reads on both grounds; darker ink on light themes.
            press: c(ramp.ink).alpha(if light { 0.08 } else { 0.12 }),
            press_solid: c(ramp.surface).alpha(0.16),
            selection: c(accent).alpha(0.3),
            light,
            material: if molded {
                Material::Molded
            } else if std::ptr::eq(ramp, &CYBERPUNK) {
                Material::Neon
            } else if std::ptr::eq(ramp, &GRUVBOX) {
                Material::Retro
            } else {
                Material::Flat
            },
            lip: c(ramp.lip),
            highlight: c(ramp.highlight),
            on_accent: if accent.0 < 0.8 { oklch(0.98, 0.0, 0.0) } else { oklch(0.18, 0.0, 0.0) },
            glass: ["#b6b7b1", "#c8c9c3", "#c2c3bd"].map(|hex| ::rune::color::hex(hex).unwrap_or(Color::WHITE)),
            print: ::rune::color::hex("#141413").unwrap_or(Color::BLACK),
            scrim: oklch(0.0, 0.0, 0.0).alpha(0.35),
            tooltip: c(ramp.tooltip),
            tooltip_ink: c(ramp.tooltip_ink),
        }
    }

    /// Distinct series colours for charts: neighbours differ in hue and in lightness, so they stay
    /// apart for colour-blind readers, and all stand 3 to 1 off the page.
    pub fn series(&self, index: usize) -> Color {
        const HUES: [f32; 8] = [254.9, 150.9, 49.9, 300.0, 23.0, 195.0, 85.0, 330.0];
        let (deep, pale) = if self.light { (0.46, 0.62) } else { (0.54, 0.69) };
        oklch(if index % 2 == 0 { deep } else { pale }, 0.15, HUES[index % HUES.len()])
    }
}

/// A pressed button scales to this over 150 ms; disabled controls,
/// menu rows and list rows never scale, and Reduce Motion turns it off.
pub const PRESS_SCALE: f32 = 0.96;

/// Recording stays visible between pulses. Reduced motion holds the dot at full opacity.
pub const RECORDING: ::rune::Cycle = ::rune::Cycle {
    period: 1.6, phase: 0.0, stops: &[(0.0, 1.0), (0.5, 0.4), (1.0, 1.0)], still: 1.0, fps: 12.0,
};

/// Links and spatial moves.
pub const EASE_LINK: Easing = Easing::cubic(0.16, 1.0, 0.3, 1.0);

/// A molded control snapping to its next stop, slow off the mark and decisive into place.
pub const EASE_DETENT: Easing = Easing::cubic(0.45, 0.0, 0.15, 1.0);

/// Moves `el`'s offset to its next stop as a molded detent does: 120 ms on [`EASE_DETENT`]. Under
/// Reduce Motion the offset lands at once.
pub fn detent(el: El) -> El {
    el.offset_motion(Anim::new(Curve::tween(0.12, EASE_DETENT)))
}

/// How long a surface takes to settle into place: a molded theme's parts are heavier, so its
/// popups take 260 ms and its sheets 300 ms on a critically damped spring, fast off the mark
/// and landing softly.
pub fn settle(p: &Palette, flat: f32, molded: f32) -> Spring {
    // A neon HUD snaps: its surfaces land in three quarters of a flat theme's time. A retro
    // theme grooves: its surfaces take a little longer and settle with a soft bounce.
    match (p.molded(), p.neon(), p.retro()) {
        (true, _, _) => Spring::from_motion(molded, 0.0),
        (_, true, _) => Spring::from_motion(flat * 0.75, 0.0),
        (_, _, true) => Spring::from_motion(flat * 1.15, 0.12),
        _ => Spring::from_motion(flat, 0.0),
    }
}

/// A menu that opens above its trigger grows from the trigger's
/// corner, 0.95 to 1 with opacity, on a critically damped 160 ms spring (260 ms molded); the
/// exit is shorter. Under Reduce Motion Rune turns it into a short fade without the scale.
pub fn pop_in(p: &Palette) -> Transition {
    let enter = settle(p, 0.16, 0.26);
    Transition::scale_anchor(0.95, Vec2 { x: 0.0, y: 1.0 })
        .springs(SpringPair::with_exit_ratio(enter, 0.75))
}

/// A new message fades in rising 8 px, on a critically damped 300 ms spring; the exit is shorter.
/// Under Reduce Motion Rune turns it into a short fade without the rise.
pub fn rise() -> Transition {
    rise_over(0.3)
}

/// Fades in rising 8 px on a critically damped spring of `seconds`; the exit is shorter.
fn rise_over(seconds: f32) -> Transition {
    Transition::offset(0.0, 8.0)
        .combined(Transition::opacity())
        .springs(SpringPair::with_exit_ratio(Spring::from_motion(seconds, 0.0), 0.75))
}

/// A sheet such as Saved chats opens from its centre, 0.96 to 1 with opacity, on a critically damped
/// 250 ms spring (300 ms molded); the exit is shorter. Under Reduce Motion Rune turns it into a
/// short fade without the scale.
pub fn sheet(p: &Palette) -> Transition {
    Transition::scale_anchor(0.96, Vec2 { x: 0.5, y: 0.5 })
        .springs(SpringPair::with_exit_ratio(settle(p, 0.25, 0.3), 0.75))
}

/// The reference's card elevation on a flat theme: a 1 point ring just outside the border (the
/// line on a light theme, a faint white edge on a dark one that dissolves into the shadow), then
/// soft layered shadows. A theme with a material of its own keeps its own.
pub fn card_shadow(el: El, p: &Palette) -> El {
    let ring = |color: Color| ::rune::Shadow { spread: 1.0, color, ..Default::default() };
    let drop = |y: f32, blur: f32, alpha: f32| ::rune::Shadow { y, blur, color: Color::BLACK.alpha(alpha), ..Default::default() };
    if p.crafted() {
        el
    } else if p.light {
        el.box_shadow(ring(p.line)).box_shadow(drop(18.0, 47.0, 0.03)).box_shadow(drop(7.5, 19.0, 0.02)).box_shadow(drop(4.0, 10.5, 0.02))
    } else {
        el.box_shadow(ring(Color::WHITE.alpha(0.11))).box_shadow(drop(1.0, 2.0, 0.2)).box_shadow(drop(2.0, 6.0, 0.2))
    }
}

/// A reply card: surface, 10 px radius, hairline ring and a soft shadow, 12 px padding. It fades
/// in rising 8 px on a critically damped 380 ms spring; Reduce Motion keeps only the fade.
pub fn card(palette: &Palette) -> El {
    ::rune::col()
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(10.0)
        .fill(palette.surface)
        .border(1.0, palette.line)
        .shadow(1.0, 2.0, oklch(0.0, 0.0, 0.0).alpha(0.05))
        .transition(rise_over(0.38))
}

/// A molded key standing on a hard 2 point `lip`: it sinks onto the lip while pressed and sounds
/// its down-stroke as the pointer lands (deeper for the `primary` key), its activation the return.
/// The lip under a key in `key`'s colour: the same colour, much darker.
pub fn key_lip(key: Color) -> Color {
    key.mix(Color::BLACK, 0.45)
}

/// A key colour as its swatch draws it: the OKLCH colour brought into sRGB by chroma.
pub fn swatch(lch: Lch) -> Color {
    let (l, c, h) = in_srgb(lch);
    oklch(l, c, h)
}

/// The ground a theme draws under its canvas: its kind (dots, scanlines, grain), opacity and
/// colour, or none on a flat theme.
pub fn ground_tone(p: &Palette) -> Option<(f32, f32, Color)> {
    if p.molded() {
        Some((0.0, 0.14, Color::BLACK))
    } else if p.neon() {
        Some((1.0, 0.07, p.accent))
    } else if p.retro() {
        Some((2.0, 0.06, p.ink))
    } else {
        None
    }
}

/// A text field's caret on a theme with a material of its own.
pub trait ThemeCaret {
    /// On a molded or neon theme, a block caret in the accent with the character under it in
    /// the accent's legend colour; a flat theme keeps the field's own caret.
    fn theme_caret(self, p: &Palette) -> Self;
}

impl ThemeCaret for El {
    fn theme_caret(self, p: &Palette) -> Self {
        if p.crafted() { self.caret(p.accent, p.selection).caret_block(p.on_accent) } else { self }
    }
}

/// A module: on a molded theme it shades from a lighter top to its metal with a lit top edge;
/// on a flat theme it is the plain page fill.
pub fn module(el: El, p: &Palette) -> El {
    if p.neon() {
        el.fill(p.page).border(1.0, p.accent.alpha(0.3)).shadow(0.0, 24.0, p.accent.alpha(0.1))
    } else if p.retro() {
        el.fill(p.page).border(1.5, p.line_strong).shadow(4.0, 0.0, p.lip)
    } else if p.molded() {
        el.gradient(p.hover, p.page).border_gradient(1.0, p.highlight, p.line_strong)
    } else {
        el.fill(p.page)
    }
}

/// A molded readout's gray LCD: a recessed window of reflective glass, darker at its top edge,
/// lit by the room rather than from behind, with a light catch under its lower lip.
pub fn lcd(el: El, p: &Palette) -> El {
    el.radius(7.0)
        .linear_gradient(std::f32::consts::PI, [(0.0, p.glass[0]), (0.35, p.glass[1]), (1.0, p.glass[2])])
        .box_shadow(::rune::Shadow { y: 1.0, blur: 3.0, color: Color::BLACK.alpha(0.25), inset: true, ..Default::default() })
        .border(0.5, Color::BLACK.alpha(0.15))
        .shadow(1.0, 0.0, Color::WHITE)
}

/// A lamp: a small round light in `color`, glowing on a molded theme.
pub fn led(color: Color, p: &Palette) -> El {
    let lamp = ::rune::el().size(6.0, 6.0).radius(3.0).fill(color).a11y_hidden();
    if p.crafted() { lamp.shadow(0.0, 6.0, color.alpha(0.6)) } else { lamp }
}

#[derive(Clone, Copy)]
pub struct Typography {
    pub scale: f32,
    pub ink: Color,
    /// The overlay a pressed control shows.
    pub press: Color,
    /// Hairline and fill of an outlined control.
    pub line: Color,
    pub field: Color,
    /// The lip a key stands on, on a molded theme.
    pub lip: Option<Color>,
    /// Set in a monospaced face, as a molded or neon theme's legends are.
    pub mono: bool,
    /// A neon theme's accent: its keys are outlined in it, and its legends print in capitals
    /// with a little tracking, as a HUD's do.
    pub neon: Option<Color>,
    /// Legends print in lowercase, as a molded theme's keys are printed.
    pub lower: bool,
}

impl Typography {
    pub fn new(scale: f32, palette: &Palette) -> Self {
        Self {
            line: palette.line,
            field: if palette.molded() || palette.retro() { palette.surface } else { palette.field },
            lip: (palette.molded() || palette.retro()).then_some(palette.lip),
            mono: palette.crafted(),
            neon: palette.neon().then_some(palette.accent),
            lower: palette.molded(),
            scale,
            ink: palette.ink,
            press: palette.press,
        }
    }

    pub fn font(self, size: f32, weight: f32) -> TextStyle {
        let style = TextStyle::new(size * self.scale, weight);
        let style = if self.mono { style.mono() } else { style };
        if self.neon.is_some() { style.tracking(0.3) } else { style }
    }

    /// A text field's style: 16 points or more, so mobile browsers never zoom into it.
    pub fn input(self) -> TextStyle {
        TextStyle::new((16.0 * self.scale).max(16.0), 400.0)
    }

    pub fn text(self, value: impl Into<String>) -> El {
        text(value).font(self.font(13.0, 400.0)).color(self.ink)
    }

    /// A control's printed legend: lowercase on a molded theme, as its keys are printed, and
    /// capitals on a neon one, as a HUD's are. The control keeps the original wording as its
    /// accessible name.
    pub fn legend(self, label: impl Into<String>) -> El {
        let mut label = label.into();
        // Legends are almost always ASCII: change those in place, without a second string.
        match (self.neon.is_some(), self.lower, label.is_ascii()) {
            (true, _, true) => label.make_ascii_uppercase(),
            (true, _, false) => label = label.to_uppercase(),
            (false, true, true) => label.make_ascii_lowercase(),
            (false, true, false) => label = label.to_lowercase(),
            (false, false, _) => {}
        }
        self.text(label)
    }
}

/// Minimum press area for panel controls.
pub const TARGET: f32 = 44.0;

/// Geometry shared by conversations and their tools.
pub mod chat {
    use super::{Color, El, Palette, oklch};

    /// The glyphs share a fixed slot. Retarget from the current frame on a quick retry.
    pub fn feedback_icon(icon: El, visible: bool) -> El {
        let seconds = if visible { 0.16 } else { 0.10 };
        let motion = super::Anim::new(super::Curve::tween(seconds, super::EASE_LINK));
        icon.opacity(if visible { 1.0 } else { 0.0 }).opacity_motion(motion)
            .scale(if visible { 1.0 } else { 0.9 }).scale_motion(motion)
    }

    pub fn row_menu(p: &Palette) -> super::Transition {
        super::Transition::scale_anchor(0.95, super::Vec2 { x: 1.0, y: 0.0 })
            .springs(super::SpringPair::with_exit_ratio(super::settle(p, 0.16, 0.26), 0.75))
    }

    pub const DISABLED: f32 = 0.68;
    pub const INLINE: f32 = 640.0;
    pub const DESKTOP_TITLE: f32 = 28.0;
    pub fn ground(p: &Palette) -> Color {
        if p.light || p.crafted() { p.page } else { oklch(0.232, 0.002, 18.0) }
    }
    pub fn prompt(p: &Palette) -> Color {
        if p.light || p.crafted() { p.surface } else { oklch(0.213, 0.0, 0.0) }
    }

    /// The prompt already draws its own edge, so only the drop shadow is needed.
    pub fn lift(holder: El, p: &Palette, focused: bool) -> El {
        if p.neon() {
            holder.shadow(0.0, 18.0, p.accent.alpha(if focused { 0.25 } else { 0.0 }))
        } else if p.retro() {
            holder.shadow(4.0, 0.0, p.lip)
        } else if p.molded() {
            holder
        } else {
            holder.shadow(4.0, 12.0, Color::BLACK.alpha(if p.light { 0.065 } else { 0.22 }))
        }
    }

    pub const PILL: f32 = super::TARGET / 2.0;
    pub const PROMPT: f32 = 28.0;
    pub const BUBBLE: f32 = 20.0;
    pub const MENU: f32 = 16.0;
    pub const ROW: f32 = 10.0;
    pub const FRAME: f32 = 14.0;
    pub const BODY: f32 = 15.0;
    pub const TITLE: f32 = 24.0;
}

impl Palette {
    pub fn action_radius(&self) -> f32 {
        if self.neon() { 2.0 } else if self.retro() { 4.0 } else if self.molded() { 6.0 } else { chat::PILL }
    }
}

/// Geometry and type shared by the reading panel's settings.
pub mod settings {
    use super::{Typography, TextStyle};
    pub const WIDE: f32 = 880.0;
    pub const VALUE: f32 = 0.52;
    pub const SINGLE: f32 = 580.0;
    pub const INDEX: f32 = 368.0;
    pub const DETAIL: f32 = 648.0;
    pub const INSET: f32 = 16.0;
    pub const SIDE: f32 = 24.0;
    pub const LEAD: f32 = 48.0;
    pub const HEADER: f32 = 68.0;
    pub use super::TARGET;
    pub const ROW: f32 = 48.0;
    pub const LIST_ROW: f32 = 64.0;
    pub const GROUP: f32 = 28.0;
    pub const FIELD_GAP: f32 = 18.0;
    pub const GAP: f32 = 10.0;
    pub const HINT: f32 = 6.0;
    pub const PAD: f32 = 8.0;
    pub const EDGE: f32 = 12.0;
    pub const FOOT: f32 = 32.0;
    pub const GLYPH: f32 = 16.0;
    pub const ICON: f32 = 20.0;
    pub const RADIUS: f32 = 6.0;
    pub const RULE: f32 = 1.0;
    pub const FOCUS: f32 = 2.0;
    pub const NUMBER: f32 = 92.0;
    pub const SITES: f32 = 140.0;
    pub const SITE_COLUMNS: f32 = 484.0;
    pub const PROMPT: f32 = 180.0;
    pub const MENU: f32 = 176.0;
    pub const FACT: f32 = 240.0;
    pub const MENU_PAD: f32 = 4.0;
    pub const MENU_RADIUS: f32 = 10.0;
    pub const RADIO: f32 = 5.0;
    pub const SWITCH: (f32, f32, f32, f32) = (28.0, 12.0, 12.0, 12.0);
    pub const SLIDER: (f32, f32, f32, f32) = (44.0, 20.0, 16.0, 20.0);

    pub fn title(t: Typography) -> TextStyle { t.font(21.0, 600.0).lh(26.0 * t.scale) }
    pub fn group(t: Typography) -> TextStyle { t.font(16.0, 600.0).lh(20.0 * t.scale) }
    pub fn label(t: Typography) -> TextStyle { t.font(15.0, 400.0).lh(23.0 * t.scale) }
    pub fn action(t: Typography) -> TextStyle { t.font(15.0, 500.0).lh(23.0 * t.scale) }
    pub fn hint(t: Typography) -> TextStyle { t.font(13.0, 400.0).lh(20.0 * t.scale) }
    pub fn segment(t: Typography) -> TextStyle { t.font(13.5, 500.0).lh(20.0 * t.scale) }
    pub fn number(t: Typography) -> TextStyle { t.font(15.0, 500.0).lh(23.0 * t.scale).features("'tnum' 1") }
    pub fn total(t: Typography) -> TextStyle { t.font(22.0, 600.0).lh(28.0 * t.scale).features("'tnum' 1") }
    pub fn code(t: Typography) -> TextStyle { t.font(14.0, 400.0).mono().lh(21.0 * t.scale).features("'tnum' 1") }
    pub fn input(t: Typography, sites: bool) -> TextStyle {
        t.input().lh((if sites { 25.0 } else { 24.0 }) * t.scale.max(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The welcome page is HTML, so it repeats the ramps as CSS; both must hold the same colours.
    #[test]
    fn the_welcome_page_wears_the_same_themes() {
        let css = include_str!("../../../public/welcome/style.css");
        for (selector, ramp) in [
            (":root", &DARK),
            ("[data-theme=\"light\"]", &LIGHT),
            ("[data-theme=\"gruvbox\"]", &GRUVBOX),
            ("[data-theme=\"hardware\"]", &HARDWARE),
            ("[data-theme=\"cyberpunk\"]", &CYBERPUNK),
        ] {
            let start = css.find(&format!("\n{selector} {{")).expect(selector);
            let block = &css[start..start + css[start..].find("\n}").unwrap()];
            let roles = [
                ("page", ramp.page), ("canvas", ramp.canvas), ("surface", ramp.surface), ("field", ramp.field),
                ("hover", ramp.hover), ("hover-2", ramp.hover_2), ("ink", ramp.ink), ("ink-2", ramp.ink_2),
                ("ink-3", ramp.ink_3), ("line", ramp.line), ("line-strong", ramp.line_strong), ("accent", ramp.accent),
                ("green", ramp.green), ("orange", ramp.orange), ("red", ramp.red), ("lip", ramp.lip),
            ];
            for (role, (l, c, h)) in roles {
                let hue = if c == 0.0 { "none".into() } else { h.to_string() };
                let line = format!("  --{role}: oklch({l} {c} {hue});");
                assert!(block.contains(&line), "{selector} in public/welcome/style.css needs{line}");
            }
        }
    }

    /// WCAG AA for body text, 4.5 to 1, for every ink that carries words.
    #[test]
    fn every_ink_reads_on_every_ground() {
        for theme in ["light", "dark", "gruvbox", "cyberpunk", "hardware"] {
            let p = Palette::for_theme(theme);
            let inks = [("ink", p.ink), ("ink_2", p.ink_2), ("ink_3", p.ink_3), ("accent_ink", p.accent_ink), ("red", p.red)];
            for (name, ink) in inks {
                for ground in [p.page, p.canvas, p.surface, p.field] {
                    let (a, b) = (ink.luminance(), ground.luminance());
                    let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(ratio >= 4.5, "{theme} {name} is {ratio:.2} to 1; change its lightness in the ramp");
                }
            }
        }
    }
}
