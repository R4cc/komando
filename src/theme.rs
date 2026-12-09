//! Colors: the App Theme (Komando's chrome), the Terminal Theme (terminal content), and the
//! Project color presets. The two themes are independent settings.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use gpui::{Hsla, Rgba, rgb, rgba};

mod catalog;
mod components;
mod terminal_colors;
pub use terminal_colors::{
    DARK_TERMINAL_COLORS, DEFAULT_TERMINAL_COLORS, LIGHT_TERMINAL_COLORS, MATCH_THEME, TerminalColors, terminal_colors,
    terminal_colors_list,
};
use std::sync::LazyLock;

pub const DEFAULT_THEME: &str = "komando-default";

macro_rules! color_tokens {
    ($($field:ident),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq)]
        pub struct ThemeColors { $(pub $field: u32,)+ }
        impl ThemeColors {
            fn read(color: &impl Fn(&str) -> u32) -> Self {
                Self { $($field: color(&stringify!($field).replace('_', "-")),)+ }
            }
        }
    };
}

color_tokens! {
    background, foreground, card, card_foreground, popover, popover_foreground,
    primary, primary_foreground, secondary, secondary_foreground, muted, muted_foreground,
    accent, accent_foreground, destructive, destructive_foreground, border, input, ring,
    sidebar, sidebar_foreground, sidebar_primary, sidebar_primary_foreground,
    sidebar_accent, sidebar_accent_foreground, sidebar_border, sidebar_ring,
    chart_1, chart_2, chart_3, chart_4, chart_5,
}

/// The UI font of every theme.
pub const SANS_FONT: &str = "Geist";
/// The monospace font of every theme.
pub const MONO_FONT: &str = "JetBrains Mono";
/// The terminal's font when none is set in Settings.
pub const TERMINAL_FONT: &str = "Cascadia Mono";

/// One native variant of an embedded source theme. A theme is only colors: fonts,
/// corner radii and shadows are the same in every theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub source: &'static str,
    pub dark: bool,
    pub colors: ThemeColors,
}

pub static DARK_THEMES: LazyLock<Vec<ThemeSpec>> = LazyLock::new(|| catalog::load(true));
pub static LIGHT_THEMES: LazyLock<Vec<ThemeSpec>> = LazyLock::new(|| catalog::load(false));

pub fn themes(dark: bool) -> &'static [ThemeSpec] {
    if dark { &DARK_THEMES } else { &LIGHT_THEMES }
}

/// Removed and unknown theme IDs resolve to Graphite, the default, in the requested mode.
pub fn theme(dark: bool, id: &str) -> &'static ThemeSpec {
    let list = themes(dark);
    list.iter().find(|t| t.id == id).unwrap_or(&list[0])
}

#[derive(Clone, Copy)]
pub struct AppPalette {
    pub dark: bool,
    pub font_family: &'static str,
    pub mono_family: &'static str,
    pub canvas: Hsla,
    pub background: Hsla,
    pub sidebar: Hsla,
    pub surface: Hsla,
    pub surface_text: Hsla,
    pub popover: Hsla,
    pub popover_text: Hsla,
    pub hover: Hsla,
    pub hover_text: Hsla,
    pub muted: Hsla,
    pub muted_text: Hsla,
    pub active: Hsla,
    pub active_text: Hsla,
    pub border: Hsla,
    pub input: Hsla,
    pub focus: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_faint: Hsla,
    pub brand: Hsla,
    pub brand_soft: Hsla,
    pub on_brand: Hsla,
    pub secondary: Hsla,
    pub on_secondary: Hsla,
    pub danger: Hsla,
    pub on_danger: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    navigation: ThemeColors,
}

impl AppPalette {
    pub fn dark() -> Self { Self::from_theme(&DARK_THEMES[0]) }

    pub fn from_theme(t: &ThemeSpec) -> Self {
        let c = t.colors;
        let hover = hover_fill(hex(c.background), c.accent, c.foreground);
        let text_muted = hex(readable(readable(c.muted_foreground, c.background, 4.5), packed(hover), 4.5));
        let (active, active_text) = active_colors(c);
        // Errors are written in it as often as it fills a button: readable as text on the window
        // and on a hovered row, as `text_muted` is.
        let danger = hex(readable(readable(c.destructive, c.background, 4.5), packed(hover), 4.5));
        Self {
            dark: t.dark,
            font_family: SANS_FONT, mono_family: MONO_FONT,
            canvas: hex(c.background), background: hex(c.background), sidebar: hex(c.sidebar),
            surface: hex(c.card), surface_text: hex(readable(c.card_foreground, c.card, 4.5)),
            popover: hex(c.popover), popover_text: hex(readable(c.popover_foreground, c.popover, 4.5)),
            hover, hover_text: hex(readable(c.foreground, packed(hover), 4.5)),
            muted: hex(c.muted), muted_text: hex(readable(c.muted_foreground, c.muted, 4.5)),
            active, active_text,
            border: hex(c.border), input: hex(c.input), focus: hex(c.ring),
            text: hex(readable(c.foreground, c.background, 4.5)),
            text_muted, text_faint: text_muted,
            brand: hex(c.primary), on_brand: hex(readable(c.primary_foreground, c.primary, 4.5)),
            brand_soft: active, secondary: hex(c.secondary),
            on_secondary: hex(readable(c.secondary_foreground, c.secondary, 4.5)),
            danger, on_danger: hex(readable(c.destructive_foreground, packed(danger), 4.5)),
            success: hex(if t.dark { 0x86b98b } else { 0x137a3c }),
            warning: hex(if t.dark { 0xd9bc7b } else { 0x865a12 }), navigation: c,
        }
    }

    /// Apply sidebar-specific foreground, selection, primary, border and focus tokens.
    pub fn navigation(mut self) -> Self {
        let c = self.navigation;
        self.background = self.sidebar;
        self.text = hex(readable(c.sidebar_foreground, c.sidebar, 4.5));
        self.hover = hover_fill(self.sidebar, c.sidebar_accent, c.sidebar_foreground);
        self.hover_text = self.text;
        self.text_muted = hex(readable(readable(c.muted_foreground, c.sidebar, 4.5), packed(self.hover), 4.5));
        self.text_faint = self.text_muted;
        self.active = hex(c.sidebar_accent);
        // A light theme's sidebar accent is often a single step off the sidebar (about 1.09:1 in
        // the default), too faint to find the selected row at a glance. Take it toward the text
        // until it stands apart.
        if !self.dark {
            let mut step = 0.;
            while contrast(packed(self.active), c.sidebar) < MIN_SELECTED_CONTRAST && step < 0.3 {
                step += 0.02;
                self.active = hex(c.sidebar_accent).blend(hex(c.sidebar_foreground).opacity(step));
            }
        }
        self.active_text = hex(readable(c.sidebar_accent_foreground, packed(self.active), 4.5));
        self.brand_soft = self.active;
        self.brand = hex(c.sidebar_primary);
        self.on_brand = hex(readable(c.sidebar_primary_foreground, c.sidebar_primary, 4.5));
        self.border = hex(c.sidebar_border);
        self.focus = hex(c.sidebar_ring);
        self
    }

    pub fn panel(mut self) -> Self {
        let c = self.navigation;
        self.background = self.surface;
        self.text = self.surface_text;
        self.hover = hover_fill(self.surface, c.accent, c.card_foreground);
        self.hover_text = hex(readable(c.card_foreground, packed(self.hover), 4.5));
        self.text_muted = hex(readable(readable(c.muted_foreground, c.card, 4.5), packed(self.hover), 4.5));
        self.text_faint = self.text_muted;
        self.brand = hex(c.primary);
        self.on_brand = hex(readable(c.primary_foreground, c.primary, 4.5));
        self.border = hex(c.border);
        self.focus = hex(c.ring);
        (self.active, self.active_text) = active_colors(c);
        self.brand_soft = self.active;
        self
    }

    pub fn highlighted(mut self) -> Self {
        self.background = self.active;
        self.text = self.active_text;
        self.text_muted = self.active_text;
        self.text_faint = self.active_text;
        self.brand = self.active_text;
        self
    }

    /// Keep controls gently rounded and cap the larger corners of panels.
    pub fn corner(self, base: f32) -> gpui::Pixels {
        gpui::px(base.clamp(4., 12.))
    }

    /// Visible hover/press feedback without sacrificing a button's text contrast.
    pub fn interactive_surface(self, background: Hsla, foreground: Hsla, pressed: bool) -> Hsla {
        let target = if self.dark { 0xffffff } else { 0 };
        let amount = if pressed { 0.12 } else { 0.07 };
        let candidate = background.blend(hex(target).opacity(amount));
        let candidate = if packed(candidate) == packed(background) || contrast(packed(candidate), packed(foreground)) < 4.5 {
            background.blend(hex(target ^ 0xffffff).opacity(amount))
        } else { candidate };
        hex(readable(packed(candidate), packed(foreground), 4.5))
    }

    /// The fill of a small button whose menu is open, or under the pointer where its surface is
    /// the hover color already: a step past the hover, in the same gray. Not the selection's
    /// color, which is a light theme's green and would swallow the button's gray icon.
    pub fn open_fill(self) -> Hsla {
        self.interactive_surface(self.hover, self.text_muted, true)
    }

    /// Let `backdrop` show through by `t` (0–1).
    pub fn translucent(mut self, t: f32, backdrop: Backdrop) -> Self {
        let t = t.clamp(0., 1.);
        let reach = backdrop.reach();
        self.canvas.a *= 1. - reach.canvas * t;
        self.sidebar.a *= 1. - reach.panels * t;
        self.background.a *= 1. - reach.panels * t;
        self
    }
}

/// What a see-through window shows behind its surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backdrop {
    /// Windows' Mica: the desktop blurred and tinted to the app's mode, so text stays
    /// readable over it with little of the surfaces left.
    Mica,
    /// The desktop and the windows behind as they are: the surfaces keep more of their
    /// color, or busy wallpaper would make text hard to read.
    Desktop,
}

/// Roughly what Windows' Mica looks like with nothing over it: its dark or light base tone.
/// The real thing takes a little of the wallpaper's color too.
pub fn mica_base(dark: bool) -> Hsla {
    // Dark Mica measured on a Windows 11 desktop; light is its documented base.
    hex(if dark { 0x1a1a1b } else { 0xf3f3f3 })
}

/// How much of each surface lets the backdrop through at full transparency.
struct Reach {
    canvas: f32,
    panels: f32,
    terminal: f32,
}

impl Backdrop {
    fn reach(self) -> Reach {
        match self {
            Self::Mica => Reach { canvas: 1., panels: 0.8, terminal: 0.9 },
            Self::Desktop => Reach { canvas: 0.92, panels: 0.55, terminal: 0.7 },
        }
    }
}

/// Some source themes use the same gray for accent and muted surfaces. Use their
/// primary pair for selected controls so the checked segment remains visible.
fn active_colors(c: ThemeColors) -> (Hsla, Hsla) {
    let (background, foreground) = if contrast(c.accent, c.muted) < 1.15 {
        (c.primary, c.primary_foreground)
    } else {
        (c.accent, c.accent_foreground)
    };
    (hex(background), hex(readable(foreground, background, 4.5)))
}

/// A hovered row in a menu or list, which sit on the popover color: the theme's accent, as
/// in the themes these come from. When the accent is too close to the popover to tell apart,
/// the popover moved toward the text color instead. Never derived from the window background:
/// on a dark theme whose background is darker than its popover, that made the hovered row
/// darker than the menu and nearly invisible.
pub(crate) fn menu_hover(c: ThemeColors) -> (Hsla, Hsla) {
    const VISIBLE: f32 = 1.3;
    let background = if contrast(c.accent, c.popover) >= VISIBLE {
        c.accent
    } else {
        let popover = hex(c.popover);
        let mut step = 0.08;
        let mut mixed = packed(popover.blend(hex(c.popover_foreground).opacity(step)));
        while contrast(mixed, c.popover) < VISIBLE && step < 0.5 {
            step += 0.04;
            mixed = packed(popover.blend(hex(c.popover_foreground).opacity(step)));
        }
        mixed
    };
    let foreground = if background == c.accent { c.accent_foreground } else { c.popover_foreground };
    (hex(background), hex(readable(foreground, background, 4.5)))
}

/// How far a selected sidebar row's fill stands from the sidebar in a light theme.
const MIN_SELECTED_CONTRAST: f32 = 1.3;

/// How far a hovered row or button stands from what it sits on: enough to see where the
/// pointer is, still well short of a selected row.
const MIN_HOVER_CONTRAST: f32 = 1.1;

/// The fill under the pointer on `base`: a little of the theme's accent, as in the themes these
/// come from. A light theme's accent is often a step or two off its surfaces (about 1.03:1 on
/// the default's sidebar), too close to see; then it moves on toward the text until it shows.
fn hover_fill(base: Hsla, accent: u32, foreground: u32) -> Hsla {
    let tinted = base.blend(hex(accent).opacity(0.35));
    let mut fill = tinted;
    let mut step = 0.;
    while contrast(packed(fill), packed(base)) < MIN_HOVER_CONTRAST && step < 0.3 {
        step += 0.01;
        fill = tinted.blend(hex(foreground).opacity(step));
    }
    fill
}

/// `fg` where it reads at `minimum` against `bg`; otherwise the nearest color, of its hue, that
/// does. For a color chosen elsewhere (a project's, a status) drawn on a fill it wasn't picked for.
pub fn legible(fg: Hsla, bg: Hsla, minimum: f32) -> Hsla {
    hex(readable(packed(fg), packed(bg), minimum))
}

/// `fg` taken toward `bg` as far as it can go and still read at `minimum`: quieter text that
/// stays readable, where an opacity would fade it past that.
pub fn faded(fg: Hsla, bg: Hsla, minimum: f32) -> Hsla {
    let (fg, bg) = (packed(fg), packed(bg));
    if contrast(fg, bg) <= minimum { return hex(fg); }
    let mix = |amount: f32| {
        let ch = |shift: u32| {
            let a = ((fg >> shift) & 255) as f32;
            let b = ((bg >> shift) & 255) as f32;
            (a + (b - a) * amount).round() as u32
        };
        (ch(16) << 16) | (ch(8) << 8) | ch(0)
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..16 {
        let mid = (low + high) / 2.;
        if contrast(mix(mid), bg) >= minimum { low = mid; } else { high = mid; }
    }
    hex(mix(low))
}

/// `0xrrggbb` of a color, ignoring its alpha.
pub fn packed(color: Hsla) -> u32 {
    let c: Rgba = color.into();
    let ch = |c: f32| (c * 255.).round() as u32;
    (ch(c.r) << 16) | (ch(c.g) << 8) | ch(c.b)
}

/// Preserve a color when readable against its pair. Otherwise minimally move it
/// towards black or white, keeping its hue for as long as possible.
fn readable(fg: u32, bg: u32, minimum: f32) -> u32 {
    if contrast(fg, bg) >= minimum { return fg; }
    let target: u32 = if contrast(0, bg) > contrast(0xffffff, bg) { 0 } else { 0xffffff };
    let mix = |amount: f32| {
        let ch = |shift: u32| {
            let a = ((fg >> shift) & 255u32) as f32;
            let b = ((target >> shift) & 255u32) as f32;
            (a + (b - a) * amount).round() as u32
        };
        (ch(16) << 16) | (ch(8) << 8) | ch(0)
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..16 {
        let mid = (low + high) / 2.;
        if contrast(mix(mid), bg) >= minimum { high = mid; } else { low = mid; }
    }
    mix(high)
}

/// WCAG relative luminance of `0xrrggbb`.
pub fn luminance(v: u32) -> f32 {
    let channel = |c: u32| {
        let c = c as f32 / 255.;
        if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel((v >> 16) & 0xff) + 0.7152 * channel((v >> 8) & 0xff) + 0.0722 * channel(v & 0xff)
}

/// WCAG contrast ratio of two `0xrrggbb` colors.
pub fn contrast(a: u32, b: u32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// How far a Match theme terminal's selection stands from its background.
const MIN_TERMINAL_SELECTION: f32 = 1.5;

#[derive(Clone, PartialEq)]
pub struct TerminalPalette {
    pub dark: bool,
    pub background: Rgb,
    /// Opacity of the terminal's own background (below 1 when the backdrop shows through).
    pub background_alpha: f32,
    pub foreground: Rgb,
    pub cursor: Rgb,
    pub selection: Hsla,
    pub selection_foreground: Rgb,
    pub ansi: [Rgb; 16],
}

impl TerminalPalette {
    /// The default dark Terminal Colors.
    pub fn dark() -> Self {
        Self::from_colors(&DARK_TERMINAL_COLORS[0])
    }

    /// The default light Terminal Colors.
    pub fn light() -> Self {
        Self::from_colors(&LIGHT_TERMINAL_COLORS[0])
    }

    /// The terminal for one mode: the picked Terminal Colors, or with `MATCH_THEME` the
    /// colors derived from that mode's Theme.
    pub fn for_mode(dark: bool, colors_id: &str, theme: &ThemeSpec) -> Self {
        if colors_id == MATCH_THEME { Self::from_theme(theme) } else { Self::from_colors(terminal_colors(dark, colors_id)) }
    }

    /// Named Terminal Colors keep every ANSI color as published. Only the default text,
    /// cursor and selected text are adjusted where they would be hard to read.
    pub fn from_colors(c: &TerminalColors) -> Self {
        Self {
            dark: luminance(c.background) < 0.2,
            background: rgb8(c.background),
            background_alpha: 1.,
            foreground: rgb8(readable(c.foreground, c.background, 4.5)),
            cursor: rgb8(readable(c.cursor, c.background, 3.)),
            selection: hex(c.selection),
            selection_foreground: rgb8(readable(c.foreground, c.selection, 4.5)),
            ansi: c.ansi.map(rgb8),
        }
    }

    /// Theme-specific terminal neutrals and optional ANSI colors. Reds, greens, etc.
    /// retain their meaning in programs across all themes.
    pub fn from_theme(t: &ThemeSpec) -> Self {
        let c = t.colors;
        let dark_surface = luminance(c.background) < 0.2;
        let mut ansi = if dark_surface { DARK_ANSI } else { LIGHT_ANSI };
        // Gently tint semantic ANSI hues towards the theme, then keep colored text readable.
        // Programs still get red/green/blue meanings, rather than a primary hue in every slot.
        for (_, color) in ansi.iter_mut().enumerate().filter(|(i, _)| i % 8 != 0 && i % 8 != 7) {
            let blend = |channel: u8, shift: u32| ((channel as u32 * 9 + ((c.primary >> shift) & 255)) / 10) as u8;
            let tinted = Rgb { r: blend(color.r, 16), g: blend(color.g, 8), b: blend(color.b, 0) };
            let packed = ((tinted.r as u32) << 16) | ((tinted.g as u32) << 8) | tinted.b as u32;
            *color = rgb8(readable(packed, c.background, 4.5));
        }
        ansi[8] = rgb8(readable(c.muted_foreground, c.background, 4.5));
        if dark_surface {
            ansi[0] = rgb8(readable(0x454850, c.background, 1.5));
            ansi[7] = rgb8(c.foreground);
            ansi[15] = rgb8(c.foreground);
        } else {
            // Black is the text color on light surfaces, so white must stay a distinct
            // gray: programs pair them (`30;47`, `37;40`) for bars and badges.
            let white = rgb8(readable(c.background, c.background, 3.));
            ansi[0] = rgb8(c.foreground);
            ansi[7] = white;
            ansi[15] = white;
        }
        // Selected text: the theme's accent, taken toward the text until the selection is easy to
        // find (the default light theme's accent is 1.2:1 on its background).
        let mut selection = c.accent;
        let mut step = 0.;
        while contrast(selection, c.background) < MIN_TERMINAL_SELECTION && step < 0.5 {
            step += 0.02;
            selection = packed(hex(c.accent).blend(hex(c.foreground).opacity(step)));
        }
        Self {
            dark: dark_surface,
            background: rgb8(c.background), background_alpha: 1.,
            foreground: rgb8(readable(c.foreground, c.background, 4.5)),
            cursor: rgb8(readable(c.primary, c.background, 3.)),
            selection: hex(selection), selection_foreground: rgb8(readable(c.accent_foreground, selection, 4.5)), ansi,
        }
    }

    /// At full intensity the terminal lets most of the backdrop through: Mica is blurred and
    /// tinted enough to keep text readable. Its pane paints this background once; nothing
    /// inside the pane repeats it, or the layers would add up to opaque.
    ///
    /// The backdrop takes the app's light or dark tint (`backdrop_dark`). A terminal of the
    /// other tone stays opaque: a dark background over a light backdrop washes out to gray
    /// and its light text becomes unreadable (and the reverse).
    pub fn translucent(mut self, t: f32, backdrop_dark: bool, backdrop: Backdrop) -> Self {
        let t = if self.dark == backdrop_dark { t.clamp(0., 1.) } else { 0. };
        self.background_alpha = 1. - backdrop.reach().terminal * t;
        self
    }

    pub fn background_hsla(&self) -> Hsla {
        let mut c = rgb_to_hsla(self.background);
        c.a = self.background_alpha;
        c
    }

    /// Resolve a cell color, honoring palette changes the program made (OSC 4/10/11).
    pub fn resolve(&self, color: Color, overrides: &Colors) -> Rgb {
        match color {
            Color::Spec(rgb) => rgb,
            Color::Indexed(index) => overrides[index as usize].unwrap_or_else(|| self.indexed(index)),
            Color::Named(named) => overrides[named].unwrap_or_else(|| self.named(named)),
        }
    }

    /// The color a program asks about with OSC 4 (0–255), 10 (256, text), 11 (257,
    /// background) or 12 (258, cursor), using alacritty's numbering.
    pub fn color_at(&self, index: usize) -> Rgb {
        match index {
            0..=255 => self.indexed(index as u8),
            i if i == NamedColor::Background as usize => self.background,
            i if i == NamedColor::Cursor as usize => self.cursor,
            _ => self.foreground,
        }
    }

    fn named(&self, named: NamedColor) -> Rgb {
        use NamedColor::*;
        match named {
            Foreground | BrightForeground => self.foreground,
            Background => self.background,
            Cursor => self.cursor,
            DimForeground => dim(self.foreground),
            DimBlack => dim(self.ansi[0]),
            DimRed => dim(self.ansi[1]),
            DimGreen => dim(self.ansi[2]),
            DimYellow => dim(self.ansi[3]),
            DimBlue => dim(self.ansi[4]),
            DimMagenta => dim(self.ansi[5]),
            DimCyan => dim(self.ansi[6]),
            DimWhite => dim(self.ansi[7]),
            other => self.ansi[(other as usize).min(15)],
        }
    }

    fn indexed(&self, index: u8) -> Rgb {
        match index {
            0..=15 => self.ansi[index as usize],
            16..=231 => {
                let i = index - 16;
                let step = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                Rgb { r: step(i / 36), g: step((i / 6) % 6), b: step(i % 6) }
            }
            _ => {
                let v = 8 + (index - 232) * 10;
                Rgb { r: v, g: v, b: v }
            }
        }
    }
}

fn dim(c: Rgb) -> Rgb {
    Rgb { r: (c.r as u16 * 2 / 3) as u8, g: (c.g as u16 * 2 / 3) as u8, b: (c.b as u16 * 2 / 3) as u8 }
}

/// The 12 Project color presets. All read well on light and dark backgrounds.
pub const PROJECT_COLORS: [(&str, u32); 12] = [
    ("slate", 0x64748b),
    ("red", 0xef4444),
    ("orange", 0xf97316),
    ("amber", 0xf59e0b),
    ("lime", 0x84cc16),
    ("green", 0x22c55e),
    ("teal", 0x14b8a6),
    ("cyan", 0x06b6d4),
    ("blue", 0x3b82f6),
    ("indigo", 0x6366f1),
    ("violet", 0x8b5cf6),
    ("pink", 0xec4899),
];

/// A preset name or `#rrggbb`. Unknown values fall back to slate.
pub fn project_color(value: &str) -> Hsla {
    if let Some(hexstr) = value.strip_prefix('#')
        && hexstr.len() == 6
        && hexstr.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(v) = u32::from_str_radix(hexstr, 16)
    {
        return hex(v);
    }
    let v = PROJECT_COLORS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(value))
        .map(|(_, v)| *v)
        .unwrap_or(PROJECT_COLORS[0].1);
    hex(v)
}

/// A Project color as `#RRGGBB`, as the color field shows it.
pub fn project_color_hex(value: &str) -> String {
    let v = parse_project_hex(value)
        .or_else(|| PROJECT_COLORS.iter().find(|(name, _)| name.eq_ignore_ascii_case(value)).map(|(_, v)| *v))
        .unwrap_or(PROJECT_COLORS[0].1);
    format!("#{v:06X}")
}

/// A typed hex color (`#RRGGBB`, `#RGB`, the `#` optional) as a Project color: a preset's
/// name when it is one, otherwise `#RRGGBB`. `None` if it isn't a hex color.
pub fn project_color_from_hex(text: &str) -> Option<String> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    let v = parse_project_hex(&format!("#{digits}"))?;
    Some(match PROJECT_COLORS.iter().find(|(_, preset)| *preset == v) {
        Some((name, _)) => name.to_string(),
        None => format!("#{v:06X}"),
    })
}

fn parse_project_hex(value: &str) -> Option<u32> {
    let digits = value.strip_prefix('#')?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        6 => u32::from_str_radix(digits, 16).ok(),
        3 => {
            let v = u32::from_str_radix(digits, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
            Some((r * 17) << 16 | (g * 17) << 8 | (b * 17))
        }
        _ => None,
    }
}

pub fn hex(v: u32) -> Hsla {
    rgb(v).into()
}

pub fn alpha(v: u32, a: f32) -> Hsla {
    let mut c: Rgba = rgba((v << 8) | 0xff);
    c.a = a;
    c.into()
}

pub fn rgb_to_hsla(c: Rgb) -> Hsla {
    rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
}

#[rustfmt::skip]
const DARK_ANSI: [Rgb; 16] = [
    // Semantic colors are shared; from_theme replaces the neutral slots.
    rgb8(0x3f3f46), rgb8(0xf87171), rgb8(0x4ade80), rgb8(0xfacc15),
    rgb8(0x60a5fa), rgb8(0xc084fc), rgb8(0x22d3ee), rgb8(0xd4d4d8),
    rgb8(0x6b6b74), rgb8(0xfca5a5), rgb8(0x86efac), rgb8(0xfde047),
    rgb8(0x93c5fd), rgb8(0xd8b4fe), rgb8(0x67e8f9), rgb8(0xfafafa),
];

#[rustfmt::skip]
const LIGHT_ANSI: [Rgb; 16] = [
    rgb8(0x27272a), rgb8(0xdc2626), rgb8(0x15803d), rgb8(0xa16207),
    rgb8(0x1d4ed8), rgb8(0x7e22ce), rgb8(0x0e7490), rgb8(0xa1a1aa),
    rgb8(0x52525b), rgb8(0xef4444), rgb8(0x16a34a), rgb8(0xca8a04),
    rgb8(0x2563eb), rgb8(0x9333ea), rgb8(0x0891b2), rgb8(0x71717a),
];

const fn rgb8(v: u32) -> Rgb {
    Rgb { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }
}

/// The active App Theme, Terminal Theme and terminal font, shared by all views.
pub struct Appearance {
    pub app: AppPalette,
    pub term: TerminalPalette,
    pub font_family: gpui::SharedString,
    pub font_size: f32,
    /// The terminal's regular and bold font weights.
    pub font_weight: gpui::FontWeight,
    pub bold_font_weight: gpui::FontWeight,
}

impl gpui::Global for Appearance {}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(h: Hsla) -> u32 {
        let c: Rgba = h.into();
        let ch = |c: f32| (c * 255.).round() as u32;
        (ch(c.r) << 16) | (ch(c.g) << 8) | ch(c.b)
    }

    #[test]
    fn a_selected_sidebar_row_stands_out_in_light_themes() {
        for theme in LIGHT_THEMES.iter() {
            let p = AppPalette::from_theme(theme).navigation();
            let fill = contrast(packed(p.active), packed(p.sidebar));
            assert!(fill >= MIN_SELECTED_CONTRAST, "{}: selected fill {fill:.2}:1", theme.name);
            assert!(contrast(packed(p.active_text), packed(p.active)) >= 4.5, "{}: selected text", theme.name);
        }
    }

    #[test]
    fn hover_fills_show_and_status_colors_read_as_text_in_every_theme() {
        for t in themes(false).iter().chain(themes(true)) {
            let name = format!("{} ({})", t.name, if t.dark { "dark" } else { "light" });
            let p = AppPalette::from_theme(t);
            for (context, base) in [(p, p.background), (p.panel(), p.surface), (p.navigation(), p.sidebar)] {
                let step = contrast(packed(context.hover), packed(base));
                assert!(step >= MIN_HOVER_CONTRAST - 0.005, "{name}: hover {step:.2}:1 on its surface");
                assert!(contrast(packed(context.hover_text), packed(context.hover)) >= 4.48, "{name}: hovered text");
            }
            for bg in [p.background, p.surface, p.hover] {
                assert!(contrast(packed(p.danger), packed(bg)) >= 4.48, "{name}: danger text on {bg:?}");
            }
            for bg in [p.background, p.surface] {
                assert!(contrast(packed(p.success), packed(bg)) >= 4.48, "{name}: success text");
                assert!(contrast(packed(p.warning), packed(bg)) >= 4.48, "{name}: warning text");
            }
            let open = p.open_fill();
            assert_ne!(packed(open), packed(p.hover), "{name}: an open menu button stands out from a hovered one");
            assert!(contrast(packed(p.text_muted), packed(open)) >= 4.48, "{name}: icon on an open menu button");
            let term = TerminalPalette::from_theme(t);
            let selection = contrast(packed(term.selection), t.colors.background);
            assert!(selection >= MIN_TERMINAL_SELECTION, "{name}: terminal selection {selection:.2}:1");
        }
    }

    #[test]
    fn legible_and_faded_keep_text_at_the_ratio_asked_for() {
        let (green, white, gray) = (hex(0x007a55), hex(0xffffff), hex(0x525252));
        assert_eq!(packed(legible(white, green, 4.5)), 0xffffff, "a readable color is kept");
        assert!(contrast(packed(legible(hex(0x1b9247), green, 3.)), 0x007a55) >= 3.);
        let quiet = faded(gray, hex(0xfafafa), 4.5);
        let ratio = contrast(packed(quiet), 0xfafafa);
        assert!((4.5..4.8).contains(&ratio), "faded only as far as still reads: {ratio:.2}:1");
        assert_eq!(packed(faded(hex(0xaaaaaa), white, 4.5)), 0xaaaaaa, "already under the ratio: unchanged");
    }

    #[test]
    fn catalog_has_all_nine_sources_in_both_modes() {
        let expected = ["Graphite", "Sage", "Walnut", "Dusk", "Berry", "Brass", "Jade", "Lagoon", "Cobalt"];
        for dark in [false, true] {
            let list = themes(dark);
            assert_eq!(list.len(), 9);
            let mut ids = std::collections::HashSet::new();
            for (t, name) in list.iter().zip(expected) {
                assert_eq!(t.name, name);
                assert_eq!(t.dark, dark);
                assert!(ids.insert(t.id));
                assert!(t.source.starts_with("https://tweakcn.com/themes/"));
            }
        }
    }

    #[test]
    fn hovered_menu_rows_stand_out_from_the_menu_in_every_theme() {
        for dark in [true, false] {
            for t in themes(dark) {
                let (hover, text) = menu_hover(t.colors);
                let name = format!("{} ({})", t.name, if dark { "dark" } else { "light" });
                assert!(contrast(packed(hover), t.colors.popover) >= 1.3, "{name}: hover too close to the menu");
                assert!(contrast(packed(text), packed(hover)) >= 4.5, "{name}: hovered text unreadable");
            }
        }
    }

    #[test]
    fn removed_ids_and_missing_settings_resolve_to_komando_default() {
        let settings: crate::model::Settings = toml::from_str("").unwrap();
        assert_eq!(settings.dark_theme, DEFAULT_THEME);
        assert_eq!(settings.light_theme, DEFAULT_THEME);
        assert!(settings.font_family.is_empty());
        assert_eq!(settings.dark_terminal_colors, DEFAULT_TERMINAL_COLORS);
        assert_eq!(settings.light_terminal_colors, DEFAULT_TERMINAL_COLORS);
        for dark in [false, true] {
            for old in ["graphite", "ember", "ivory", "nope"] {
                assert_eq!(theme(dark, old).id, DEFAULT_THEME);
            }
        }
        let mut saved = settings;
        saved.dark_theme = "noctua".into();
        saved.light_theme = "salesforce".into();
        saved.font_family = "Cascadia Mono".into();
        let loaded: crate::model::Settings = toml::from_str(&toml::to_string(&saved).unwrap()).unwrap();
        assert_eq!(saved, loaded);
        assert_eq!(theme(true, &loaded.dark_theme).name, "Walnut");
    }

    #[test]
    fn refined_roles_reach_panels_and_every_theme_shares_the_default_typography() {
        let t = theme(true, "qrafthive");
        let p = AppPalette::from_theme(t);
        let nav = p.navigation();
        assert_eq!(value(p.brand), t.colors.primary);
        assert_eq!(value(nav.brand), t.colors.sidebar_primary);
        assert_eq!(value(nav.panel().brand), t.colors.primary);
        assert_eq!(value(p.secondary), t.colors.secondary);
        assert_eq!(value(p.active), t.colors.accent);
        assert_eq!(value(p.popover), t.colors.popover);
        for t in themes(false).iter().chain(themes(true)) {
            let p = AppPalette::from_theme(t);
            assert_eq!(p.font_family, "Geist");
            assert_eq!(p.mono_family, "JetBrains Mono");
            assert_eq!(p.corner(8.), gpui::px(8.));
        }
        assert!(TerminalPalette::from_theme(theme(true, "fl-theme")).dark);
    }

    #[test]
    fn refined_variants_have_distinct_controls_and_matching_modes() {
        for t in themes(false).iter().chain(themes(true)) {
            let c = t.colors;
            assert_eq!(luminance(c.background) < 0.2, t.dark, "{} mode", t.name);
            assert_eq!(TerminalPalette::from_theme(t).dark, t.dark);
            if t.id != DEFAULT_THEME {
                for surface in [c.background, c.sidebar, c.card, c.popover] {
                    assert_ne!(surface, 0, "{} avoids featureless black", t.name);
                }
            }
            assert_ne!(c.background, c.card, "{} panel hierarchy", t.name);
            let p = AppPalette::from_theme(t);
            assert!(contrast(value(p.active), value(p.muted)) >= 1.15, "{} {} selected controls", t.name, t.dark);
            for context in [p, p.panel()] {
                assert_ne!(context.hover, context.active, "hover is separate from selection");
                for bg in [context.background, context.surface, context.popover, context.hover] {
                    assert!(contrast(value(context.text_muted), value(bg)) >= 4.48,
                        "{} {} secondary text on {:?}", t.name, t.dark, bg);
                }
            }
            let nav = p.navigation();
            assert!(contrast(value(nav.text_muted), value(nav.background)) >= 4.48);
            assert!(contrast(value(nav.text_muted), value(nav.hover)) >= 4.48);
            for (bg, fg) in [(p.brand, p.on_brand), (p.secondary, p.on_secondary), (p.danger, p.on_danger)] {
                for pressed in [false, true] {
                    let state = p.interactive_surface(bg, fg, pressed);
                    assert_ne!(state, bg, "{} button feedback", t.name);
                    assert!(contrast(value(state), value(fg)) >= 4.48, "{} button state text", t.name);
                }
            }
        }
    }

    #[test]
    fn default_light_selection_uses_its_primary_without_changing_source_gray_tokens() {
        let t = theme(false, DEFAULT_THEME);
        assert_eq!(t.colors.accent, t.colors.muted);
        let p = AppPalette::from_theme(t);
        for context in [p, p.panel(), p.navigation().panel()] {
            assert_eq!(value(context.active), t.colors.primary);
            assert_eq!(context.brand_soft, context.active);
            assert!(contrast(value(context.active_text), value(context.active)) >= 4.48);
        }
    }

    #[test]
    fn corners_keep_controls_rounded_and_cap_panels() {
        let p = AppPalette::dark();
        for base in [3., 4., 6., 7., 8., 10.] {
            let radius = f32::from(p.corner(base));
            assert!((4. ..=10.).contains(&radius), "compact control corner {radius}");
        }
        assert!(p.corner(12.) > p.corner(8.), "panels retain their size hierarchy");
        assert!(p.corner(24.) <= gpui::px(12.));
        let mut library = gpui_component::Theme::default();
        p.apply_components(&mut library);
        assert_eq!(library.radius, gpui::px(8.));
    }

    #[test]
    fn effective_foreground_pairs_and_terminal_selections_are_readable() {
        for t in themes(false).iter().chain(themes(true)) {
            let p = AppPalette::from_theme(t);
            let nav = p.navigation();
            let term = TerminalPalette::from_theme(t);
            for (fg, bg) in [(p.text, p.background), (p.text_muted, p.background), (p.surface_text, p.surface),
                (p.popover_text, p.popover), (p.on_brand, p.brand), (p.on_secondary, p.secondary),
                (p.active_text, p.active), (p.muted_text, p.muted), (p.on_danger, p.danger), (nav.text, nav.background), (nav.active_text, nav.active)] {
                assert!(contrast(value(fg), value(bg)) >= 4.48, "{} {} contrast", t.name, t.dark);
            }
            assert!(contrast(value(rgb_to_hsla(term.foreground)), value(rgb_to_hsla(term.background))) >= 4.48);
            assert!(contrast(value(rgb_to_hsla(term.selection_foreground)), value(term.selection)) >= 4.48);
            for index in [1, 2, 3, 4, 5, 6, 9, 10, 11, 12, 13, 14] {
                assert!(contrast(value(rgb_to_hsla(term.ansi[index])), t.colors.background) >= 4.48, "{} ANSI {index}", t.name);
            }
        }
    }

    #[test]
    fn theme_colors_reach_library_controls_and_reset_when_switching() {
        let mut library = gpui_component::Theme::default();
        for id in ["noctua", "mint", "komando-default", "salesforce"] {
            let p = AppPalette::from_theme(theme(true, id));
            p.apply_components(&mut library);
            assert_eq!(library.font_family.as_ref(), SANS_FONT);
            assert_eq!(library.mono_font_family.as_ref(), MONO_FONT);
            assert_eq!(library.radius, gpui::px(8.));
            assert!(!library.shadow);
            assert_eq!(library.colors.popover, p.popover);
            assert_eq!(library.colors.primary, p.brand);
            assert_eq!(library.colors.button_primary_foreground, p.on_brand);
            assert_eq!(library.colors.secondary, p.secondary);
            assert_eq!(library.colors.ring, p.focus);
        }
    }

    #[test]
    fn xterm_extended_colors_and_color_queries_remain_standard() {
        for p in [TerminalPalette::dark(), TerminalPalette::light()] {
            assert_eq!(p.indexed(16), rgb8(0));
            assert_eq!(p.indexed(196), rgb8(0xff0000));
            assert_eq!(p.indexed(232), rgb8(0x080808));
            assert_eq!(p.indexed(255), rgb8(0xeeeeee));
            assert_eq!(p.color_at(1), p.ansi[1]);
            assert_eq!(p.color_at(NamedColor::Foreground as usize), p.foreground);
            assert_eq!(p.color_at(NamedColor::Background as usize), p.background);
            assert_eq!(p.color_at(NamedColor::Cursor as usize), p.cursor);
        }
    }

    #[test]
    fn ansi_black_and_white_stay_distinct_in_every_theme() {
        for t in themes(false).iter().chain(themes(true)) {
            let term = TerminalPalette::from_theme(t);
            let packed = |c: Rgb| value(rgb_to_hsla(c));
            for white in [7, 15] {
                let c = contrast(packed(term.ansi[0]), packed(term.ansi[white]));
                assert!(c >= 3., "{} {}: ANSI 0 and {white} are {c:.2}:1", t.name, t.dark);
            }
        }
    }

    #[test]
    fn terminal_of_the_other_tone_stays_opaque_over_the_backdrop() {
        for backdrop in [Backdrop::Mica, Backdrop::Desktop] {
            assert!(TerminalPalette::dark().translucent(1., true, backdrop).background_alpha < 1.);
            assert!(TerminalPalette::light().translucent(1., false, backdrop).background_alpha < 1.);
            assert_eq!(TerminalPalette::dark().translucent(1., false, backdrop).background_alpha, 1.);
            assert_eq!(TerminalPalette::light().translucent(1., true, backdrop).background_alpha, 1.);
        }
    }

    #[test]
    fn project_colors_are_independent_of_theme() {
        assert_eq!(project_color("red"), hex(0xef4444));
        assert_eq!(project_color("#123456"), hex(0x123456));
        assert_eq!(project_color("nonsense"), hex(0x64748b));
        // A sign is not a hex digit, though the number parser takes one.
        assert_eq!(project_color("#+fffff"), hex(0x64748b));
    }

    #[test]
    fn project_colors_round_trip_through_hex() {
        assert_eq!(project_color_hex("blue"), "#3B82F6");
        assert_eq!(project_color_hex("#12ab34"), "#12AB34");
        assert_eq!(project_color_from_hex("#3b82f6").as_deref(), Some("blue"));
        assert_eq!(project_color_from_hex("12ab34").as_deref(), Some("#12AB34"));
        assert_eq!(project_color_from_hex("#fff").as_deref(), Some("#FFFFFF"));
        assert_eq!(project_color_from_hex("#12ab3"), None);
        assert_eq!(project_color_from_hex("#+fffff"), None);
        assert_eq!(project_color_from_hex(""), None);
    }
}

