//! Color themes: `default`, `light` (light terminal background), `orange`
//! (an orange accent) and `mono` (no colors; also used when `NO_COLOR` is
//! set) follow the terminal's palette; `nord`, `gruvbox`,
//! `catppuccin-mocha` and `tokyo-night` bring their own colors and paint
//! the whole screen (24-bit when the terminal says so in `COLORTERM`, else
//! fixed 256-color indices; a terminal with only 16 colors gets `default`). Also the file icons of Files (`icons = unicode|nerd|ascii`) and
//! the look of its lists (`look = flat|boxed`).
//!
//! The screen is drawn with the terminal's own 16 palette colors (so the
//! terminal theme, e.g. Omarchy, is followed); [`apply`] then maps every
//! cell of the finished frame to the chosen theme in one pass, and to plain
//! ASCII when the locale is not UTF-8.

use std::ffi::OsStr;
use std::ffi::OsString;
#[cfg(not(test))]
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier, Style};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Standard,
    Light,
    Mono,
    /// The terminal's colors with an orange accent.
    Orange,
    Nord,
    Gruvbox,
    CatppuccinMocha,
    TokyoNight,
    /// The desktop's colors (Omarchy), see [`crate::core::system_theme`].
    System,
}

/// How many colors the terminal shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Depth {
    /// The 256-color palette (`TERM` says `256color`).
    #[default]
    Indexed,
    /// Only the 16 palette colors.
    Ansi16,
    /// 24-bit colors (`COLORTERM` is `truecolor` or `24bit`).
    True,
}

impl Depth {
    pub fn detect(colorterm: Option<&OsStr>, term: Option<&OsStr>) -> Depth {
        let has = |v: Option<&OsStr>, what: &[&str]| {
            v.is_some_and(|v| what.iter().any(|w| v.to_string_lossy().contains(w)))
        };
        if has(colorterm, &["truecolor", "24bit"]) {
            Depth::True
        } else if has(term, &["256color"]) {
            Depth::Indexed
        } else {
            Depth::Ansi16
        }
    }

    pub fn set_current(self) {
        #[cfg(test)]
        DEPTH_TEST.with(|d| d.set(self as u8));
        #[cfg(not(test))]
        DEPTH.store(self as u8, Relaxed);
    }

    pub fn current() -> Depth {
        #[cfg(test)]
        let n = DEPTH_TEST.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let n = DEPTH.load(Relaxed);
        match n {
            1 => Depth::Ansi16,
            2 => Depth::True,
            _ => Depth::Indexed,
        }
    }
}

/// A theme with its own colors: one per slot below, as 24-bit RGB and as
/// the nearest 256-color index that still passes the contrast gate
/// (measured with the F9 contrast script).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub rgb: [u32; 15],
    pub indexed: [u8; 15],
}

pub const BG: usize = 0;
pub const SURFACE: usize = 1;
pub const SEL: usize = 2;
pub const BORDER: usize = 3;
pub const TEXT: usize = 4;
pub const DIM: usize = 5;
pub const ACCENT: usize = 6;
pub const DIR: usize = 7;
pub const LINK: usize = 8;
pub const YELLOW: usize = 9;
pub const DANGER: usize = 10;
pub const GREEN: usize = 11;
pub const ARCHIVE: usize = 12;
pub const IMAGE: usize = 13;
pub const MEDIA: usize = 14;

/// The palette of `theme = system`, built from the desktop's colors.
#[cfg(not(test))]
static SYSTEM: std::sync::RwLock<Palette> = std::sync::RwLock::new(PALETTES[0]);

/// Use `p` as the palette of `theme = system`.
pub fn set_system(p: Palette) {
    #[cfg(test)]
    SYSTEM_TEST.with(|s| s.set(p));
    #[cfg(not(test))]
    if let Ok(mut s) = SYSTEM.write() {
        *s = p;
    }
}

/// Nord, Gruvbox, Catppuccin Mocha, Tokyo Night. Official colors under
/// the gate were moved a little towards the text color (nord accent, link,
/// danger, archive; gruvbox danger; catppuccin accent).
#[rustfmt::skip]
const PALETTES: [Palette; 4] = [
    Palette {
        rgb: [0x2e3440, 0x272c36, 0x434c5e, 0x7b88a1, 0xeceff4, 0xaeb7c6, 0x90c4d3, 0x81a1c1, 0xb692b0, 0xebcb8b, 0xd08a91, 0xa3be8c, 0xd18b75, 0xb692b0, 0x8fbcbb],
        indexed: [237, 236, 239, 103, 255, 250, 116, 109, 248, 186, 180, 144, 180, 248, 109],
    },
    Palette {
        rgb: [0x282828, 0x1d2021, 0x504945, 0x928374, 0xebdbb2, 0xbdae93, 0xfabd2f, 0x83a598, 0xd3869b, 0xfabd2f, 0xfb5440, 0xb8bb26, 0xfe8019, 0xd3869b, 0x8ec07c],
        indexed: [235, 234, 239, 244, 187, 144, 214, 108, 174, 214, 203, 142, 208, 174, 108],
    },
    Palette {
        rgb: [0x1e1e2e, 0x181825, 0x45475a, 0x7f849c, 0xcdd6f4, 0xa6adc8, 0xcba7f7, 0x89b4fa, 0xf5c2e7, 0xf9e2af, 0xf38ba8, 0xa6e3a1, 0xfab387, 0xf5c2e7, 0x94e2d5],
        indexed: [235, 234, 239, 103, 189, 146, 183, 111, 218, 223, 211, 151, 216, 218, 116],
    },
    Palette {
        rgb: [0x1a1b26, 0x16161e, 0x283457, 0x737aa2, 0xc0caf5, 0xa9b1d6, 0x7aa2f7, 0x7aa2f7, 0xbb9af7, 0xe0af68, 0xf7768e, 0x9ece6a, 0xff9e64, 0xbb9af7, 0x73daca],
        indexed: [234, 234, 237, 67, 153, 146, 111, 111, 141, 179, 210, 149, 215, 141, 80],
    },
];

/// The orange theme's selection bar with 24-bit colors: dark orange
/// (accent 208 on it: 4.97). With 256 colors the nearest passing tint is
/// gray, so the terminal's own gray stays.
const ORANGE_BAR: Color = Color::Rgb(0x4a, 0x32, 0x10);

fn palette() -> Option<Palette> {
    match Theme::current() {
        Theme::Nord => Some(PALETTES[0]),
        Theme::Gruvbox => Some(PALETTES[1]),
        Theme::CatppuccinMocha => Some(PALETTES[2]),
        Theme::TokyoNight => Some(PALETTES[3]),
        #[cfg(test)]
        Theme::System => Some(SYSTEM_TEST.with(std::cell::Cell::get)),
        #[cfg(not(test))]
        Theme::System => SYSTEM.read().ok().map(|p| *p),
        _ => None,
    }
}

fn slot(p: &Palette, i: usize) -> Color {
    if Depth::current() == Depth::True {
        let [_, r, g, b] = p.rgb[i].to_be_bytes();
        Color::Rgb(r, g, b)
    } else {
        Color::Indexed(p.indexed[i])
    }
}

/// The file icons in Files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Icons {
    /// Plain characters most fonts have.
    Unicode,
    /// Nerd Font glyphs (the terminal font must have them).
    #[default]
    Nerd,
    Ascii,
}

/// How the lists of Files look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    /// No frames: the selected row is a full-width bar, the sidebar has a
    /// line beside it.
    #[default]
    Flat,
    /// A rounded box around the selected row (the look before `flat`).
    Boxed,
}

#[cfg(not(test))]
static CURRENT: AtomicU8 = AtomicU8::new(0);
#[cfg(not(test))]
static ICONS: AtomicU8 = AtomicU8::new(0);
#[cfg(not(test))]
static LOOK: AtomicU8 = AtomicU8::new(0);
#[cfg(not(test))]
static DEPTH: AtomicU8 = AtomicU8::new(0);
#[cfg(not(test))]
static ASCII: AtomicBool = AtomicBool::new(false);
// Tests run in parallel threads: keep the switch per thread there.
#[cfg(test)]
thread_local! {
    static ASCII_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ICONS_TEST: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static LOOK_TEST: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static DEPTH_TEST: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static THEME_TEST: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static SYSTEM_TEST: std::cell::Cell<Palette> = const { std::cell::Cell::new(PALETTES[0]) };
}

fn ascii_on() -> bool {
    #[cfg(test)]
    return ASCII_TEST.with(std::cell::Cell::get);
    #[cfg(not(test))]
    ASCII.load(Relaxed)
}

/// True if the locale (`LC_ALL`, else `LC_CTYPE`, else `LANG`) is UTF-8.
pub fn locale_is_utf8(get: impl Fn(&str) -> Option<OsString>) -> bool {
    for key in ["LC_ALL", "LC_CTYPE", "LANG"] {
        if let Some(v) = get(key).filter(|v| !v.is_empty()) {
            let v = v.to_string_lossy().to_lowercase();
            return v.contains("utf-8") || v.contains("utf8");
        }
    }
    false
}

/// True when only ASCII is drawn (no UTF-8 locale).
pub fn ascii_only() -> bool {
    ascii_on()
}

/// Draw only ASCII (for terminals without UTF-8).
pub fn set_ascii(on: bool) {
    #[cfg(test)]
    ASCII_TEST.with(|a| a.set(on));
    #[cfg(not(test))]
    ASCII.store(on, Relaxed);
}

/// What a color means on screen. Drawing code asks for a role, never for
/// a color, so a theme can give each meaning its own color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Titles, the cursor box, bars.
    Accent,
    /// Frames of dialogs, the help and the selected row.
    Border,
    /// The background of the selected row and of key caps.
    Selection,
    /// The empty part of a bar.
    Track,
    Dir,
    Link,
    /// Devices, FIFOs, sockets (Files).
    Special,
    /// Icons of executable files (Files).
    Exec,
    /// Icons of archives (Files).
    Archive,
    /// Icons of images (Files).
    Image,
    /// Icons of audio and video (Files).
    Media,
    /// Background of the sidebar and of the title and status bars (only
    /// themes with their own colors paint it).
    Surface,
    /// Marked rows.
    Mark,
    /// Dry run, big sizes, things left alone.
    Warn,
    /// Deleting for good, errors, very big sizes.
    Danger,
    /// Done.
    Ok,
}

/// The color of role `r`, from the terminal's own palette; [`apply`] then
/// maps it for the theme in use.
pub fn role(r: Role) -> Color {
    if let Some(p) = palette() {
        return slot(
            &p,
            match r {
                Role::Accent => ACCENT,
                Role::Border => BORDER,
                Role::Selection | Role::Track => SEL,
                Role::Dir => DIR,
                Role::Link => LINK,
                Role::Special | Role::Mark | Role::Warn => YELLOW,
                Role::Danger => DANGER,
                Role::Ok | Role::Exec => GREEN,
                Role::Archive => ARCHIVE,
                Role::Image => IMAGE,
                Role::Media => MEDIA,
                Role::Surface => SURFACE,
            },
        );
    }
    match r {
        Role::Surface => Color::Reset,
        Role::Accent | Role::Border | Role::Dir => Color::Blue,
        Role::Selection | Role::Track => Color::DarkGray,
        Role::Link => Color::Magenta,
        Role::Special | Role::Mark | Role::Warn => Color::Yellow,
        Role::Danger | Role::Archive => Color::Red,
        Role::Ok | Role::Exec => Color::Green,
        Role::Image | Role::Media => Color::Cyan,
    }
}

impl Theme {
    pub fn from_name(name: &str) -> Option<Theme> {
        Some(match name {
            "default" | "standard" | "standaard" => Theme::Standard,
            "light" | "licht" => Theme::Light,
            "mono" | "none" | "geen" => Theme::Mono,
            "orange" | "oranje" => Theme::Orange,
            "nord" => Theme::Nord,
            "gruvbox" => Theme::Gruvbox,
            "catppuccin-mocha" | "catppuccin" => Theme::CatppuccinMocha,
            "tokyo-night" | "tokyonight" => Theme::TokyoNight,
            "system" | "desktop" => Theme::System,
            _ => return None,
        })
    }

    /// The name written to the config file.
    pub fn name(self) -> &'static str {
        match self {
            Theme::Standard => "standard",
            Theme::Light => "light",
            Theme::Mono => "mono",
            Theme::Orange => "orange",
            Theme::Nord => "nord",
            Theme::Gruvbox => "gruvbox",
            Theme::CatppuccinMocha => "catppuccin-mocha",
            Theme::TokyoNight => "tokyo-night",
            Theme::System => "system",
        }
    }

    /// True for the themes with their own colors (they need 256 colors).
    pub fn own_colors(self) -> bool {
        matches!(
            self,
            Theme::Nord
                | Theme::Gruvbox
                | Theme::CatppuccinMocha
                | Theme::TokyoNight
                | Theme::System
        )
    }

    /// The theme to use: `NO_COLOR` (set and not empty) always means mono;
    /// a theme with its own colors on a 16-color terminal means default.
    pub fn effective(self, no_color: Option<&OsStr>) -> Theme {
        if no_color.is_some_and(|v| !v.is_empty()) {
            Theme::Mono
        } else if self.own_colors() && Depth::current() == Depth::Ansi16 {
            Theme::Standard
        } else {
            self
        }
    }

    pub fn set_current(self) {
        #[cfg(test)]
        THEME_TEST.with(|t| t.set(self as u8));
        #[cfg(not(test))]
        CURRENT.store(self as u8, Relaxed);
    }

    pub fn current() -> Theme {
        #[cfg(test)]
        let n = THEME_TEST.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let n = CURRENT.load(Relaxed);
        match n {
            1 => Theme::Light,
            2 => Theme::Mono,
            3 => Theme::Orange,
            4 => Theme::Nord,
            5 => Theme::Gruvbox,
            6 => Theme::CatppuccinMocha,
            7 => Theme::TokyoNight,
            8 => Theme::System,
            _ => Theme::Standard,
        }
    }
}

impl Icons {
    pub fn from_name(name: &str) -> Option<Icons> {
        Some(match name {
            "unicode" => Icons::Unicode,
            "nerd" | "nerd-font" | "nerdfont" | "default" | "standard" | "standaard" => Icons::Nerd,
            "ascii" => Icons::Ascii,
            _ => return None,
        })
    }

    /// The name written to the config file.
    pub fn name(self) -> &'static str {
        match self {
            Icons::Unicode => "unicode",
            Icons::Nerd => "nerd",
            Icons::Ascii => "ascii",
        }
    }

    /// The icons to use: without a UTF-8 locale always ASCII.
    pub fn effective(self, utf8: bool) -> Icons {
        if utf8 { self } else { Icons::Ascii }
    }

    pub fn set_current(self) {
        #[cfg(test)]
        ICONS_TEST.with(|i| i.set(self as u8));
        #[cfg(not(test))]
        ICONS.store(self as u8, Relaxed);
    }

    pub fn current() -> Icons {
        #[cfg(test)]
        let n = ICONS_TEST.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let n = ICONS.load(Relaxed);
        match n {
            1 => Icons::Nerd,
            2 => Icons::Ascii,
            _ => Icons::Unicode,
        }
    }
}

impl Look {
    pub fn from_name(name: &str) -> Option<Look> {
        Some(match name {
            "flat" | "plat" => Look::Flat,
            "boxed" | "box" | "kader" => Look::Boxed,
            _ => return None,
        })
    }

    /// The name written to the config file.
    pub fn name(self) -> &'static str {
        match self {
            Look::Flat => "flat",
            Look::Boxed => "boxed",
        }
    }

    pub fn set_current(self) {
        #[cfg(test)]
        LOOK_TEST.with(|l| l.set(self as u8));
        #[cfg(not(test))]
        LOOK.store(self as u8, Relaxed);
    }

    pub fn current() -> Look {
        #[cfg(test)]
        let n = LOOK_TEST.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let n = LOOK.load(Relaxed);
        if n == 1 { Look::Boxed } else { Look::Flat }
    }
}

/// Map the colors of a finished frame to the current theme.
pub fn apply(buf: &mut Buffer) {
    let theme = Theme::current();
    if let Some(p) = palette() {
        // Own colors: every cell gets them, so no terminal color is left.
        // Dim text takes the theme's dim color (DIM itself looks different
        // in every terminal); the badge text (black) takes the background.
        let (text, dim, bg) = (slot(&p, TEXT), slot(&p, DIM), slot(&p, BG));
        for cell in &mut buf.content {
            if cell.modifier.contains(Modifier::DIM) {
                cell.fg = dim;
                cell.modifier.remove(Modifier::DIM);
            } else if cell.fg == Color::Reset {
                cell.fg = text;
            } else if cell.fg == Color::Black {
                cell.fg = bg;
            }
            if cell.bg == Color::Reset {
                cell.bg = bg;
            }
        }
    } else if theme != Theme::Standard {
        let true_color = Depth::current() == Depth::True;
        for cell in &mut buf.content {
            cell.fg = map(cell.fg, theme, true_color);
            cell.bg = map(cell.bg, theme, true_color);
        }
    }
    if ascii_on() {
        for cell in &mut buf.content {
            let sym = cell.symbol();
            if !sym.is_ascii() {
                let c = sym.chars().next().map_or(' ', ascii);
                cell.set_char(c);
            }
        }
    }
}

/// ASCII stand-in for a character (one cell; wide characters become `?`
/// and the cell after them stays a space).
pub fn ascii(c: char) -> char {
    match c {
        '█' | '▉' | '▊' | '▋' | '▌' => '#',
        '▍' | '▎' | '▏' => ' ',
        '╭' | '╮' | '╰' | '╯' | '╔' | '╗' | '╚' | '╝' | '├' | '┤' | '┼' | '┬' => {
            '+'
        }
        '─' | '═' => '-',
        // The filled part of a thin bar.
        '━' | '╸' => '=',
        '│' | '║' | '┃' => '|',
        '▸' | '›' | '»' | '→' => '>',
        '▾' => 'v',
        '■' | '▪' => '#',
        '◇' => '=',
        // File icons of the Unicode set: files in the ASCII set.
        '≡' | '♪' | '▶' | '▣' | '▤' => '.',
        '←' => '<',
        '↑' => '^',
        '↓' => 'v',
        '●' => '*',
        '•' => '-',
        '≥' => '>',
        '·' | '…' => '.',
        '✓' => '+',
        '⠋' | '⠸' | '⠴' | '⠇' => '|',
        '⠙' | '⠼' | '⠧' => '/',
        '⠹' | '⠦' | '⠏' => '-',
        'ë' | 'é' | 'è' | 'ê' => 'e',
        'ï' | 'í' => 'i',
        'ö' | 'ó' => 'o',
        'ü' | 'ú' => 'u',
        'á' | 'à' | 'ä' => 'a',
        'Ë' | 'É' => 'E',
        _ => '?',
    }
}

/// The selected row: a soft tint of the accent where the theme knows its
/// colors (24-bit), else the theme's selection band; inverted without
/// colors.
pub fn highlight() -> Style {
    match Theme::current() {
        Theme::Mono => Style::new().reversed(),
        _ => Style::new().bg(tint()),
    }
}

/// Key caps in the bars: the selection band, or inverted without colors.
pub fn keycap() -> Style {
    match Theme::current() {
        Theme::Mono => Style::new().reversed(),
        _ => Style::new().bg(role(Role::Selection)),
    }
}

/// Most of the accent in the tint of the selected row (percent).
const TINT: u32 = 22;

/// The selected row's background: with 24-bit colors and a palette the
/// most accent (up to [`TINT`]) that keeps the text and the accent at a
/// contrast of 4.5 on it; else the theme's own selection color.
fn tint() -> Color {
    use crate::core::system_theme::ratio;
    let Some(p) = palette() else {
        return role(Role::Selection);
    };
    if Depth::current() != Depth::True {
        return slot(&p, SEL);
    }
    let mix = |t: u32| {
        let one = |shift: u32| {
            let (a, b) = ((p.rgb[ACCENT] >> shift) & 0xff, (p.rgb[BG] >> shift) & 0xff);
            ((a * t + b * (100 - t) + 50) / 100) << shift
        };
        one(16) | one(8) | one(0)
    };
    let readable = |c: u32| ratio(p.rgb[TEXT], c) >= 4.5 && ratio(p.rgb[ACCENT], c) >= 4.5;
    match (6..=TINT).rev().map(mix).find(|&c| readable(c)) {
        Some(c) => {
            let [_, r, g, b] = c.to_be_bytes();
            Color::Rgb(r, g, b)
        }
        None => slot(&p, SEL),
    }
}

/// Lines between the parts of the screen: a quiet gray, never as bright as
/// the text. Dim without colors or with only 16 colors.
pub fn rule() -> Style {
    let dim = Style::new().add_modifier(Modifier::DIM);
    match (Theme::current(), palette()) {
        (Theme::Mono, _) => dim,
        (_, Some(p)) => Style::new().fg(slot(&p, SEL)),
        _ if Depth::current() == Depth::Ansi16 => dim,
        (Theme::Light, _) => Style::new().fg(Color::Indexed(250)),
        _ => Style::new().fg(Color::Indexed(239)),
    }
}

/// A label on a colored background (DRY-RUN, danger titles); inverted
/// without colors.
pub fn badge(color: Color) -> Style {
    match Theme::current() {
        Theme::Mono => Style::new().reversed().bold(),
        _ => Style::new().fg(Color::Black).bg(color).bold(),
    }
}

fn map(c: Color, theme: Theme, true_color: bool) -> Color {
    match theme {
        Theme::Standard
        | Theme::Nord
        | Theme::Gruvbox
        | Theme::CatppuccinMocha
        | Theme::TokyoNight
        | Theme::System => c,
        Theme::Mono => Color::Reset,
        // The accent (blue in the terminal palette) becomes orange; with
        // 24-bit colors the selection bar becomes dark orange.
        Theme::Orange => match c {
            Color::Blue => Color::Indexed(208),
            Color::DarkGray if true_color => ORANGE_BAR,
            other => other,
        },
        // Darker shades (256-color palette) that stay readable on white;
        // the empty part of a bar becomes light gray.
        Theme::Light => match c {
            Color::Yellow => Color::Indexed(130),
            // 23, not 30: 30 on white has a contrast of only 4.4.
            Color::Cyan => Color::Indexed(23),
            Color::Green => Color::Indexed(28),
            Color::Red => Color::Indexed(160),
            Color::Blue => Color::Indexed(25),
            Color::Magenta => Color::Indexed(127),
            Color::DarkGray => Color::Indexed(252),
            other => other,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_keep_the_colors_the_screens_always_had() {
        let want = [
            (Role::Accent, Color::Blue),
            (Role::Border, Color::Blue),
            (Role::Dir, Color::Blue),
            (Role::Selection, Color::DarkGray),
            (Role::Track, Color::DarkGray),
            (Role::Link, Color::Magenta),
            (Role::Special, Color::Yellow),
            (Role::Mark, Color::Yellow),
            (Role::Warn, Color::Yellow),
            (Role::Danger, Color::Red),
            (Role::Ok, Color::Green),
            (Role::Exec, Color::Green),
            (Role::Archive, Color::Red),
            (Role::Image, Color::Cyan),
            (Role::Media, Color::Cyan),
        ];
        for (r, c) in want {
            assert_eq!(role(r), c, "{r:?}");
        }
    }
    use ratatui::layout::Rect;
    use ratatui::style::Modifier;

    /// Text attributes that keep meaning without colors.
    const KEPT: Modifier = Modifier::REVERSED.union(Modifier::BOLD);

    #[test]
    fn names_and_no_color() {
        assert_eq!(Theme::from_name("light"), Some(Theme::Light));
        assert_eq!(Theme::from_name("licht"), Some(Theme::Light));
        assert_eq!(Theme::from_name("mono"), Some(Theme::Mono));
        assert_eq!(Theme::from_name("default"), Some(Theme::Standard));
        assert_eq!(Theme::from_name("purple"), None);
        assert_eq!(Theme::from_name("orange"), Some(Theme::Orange));
        assert_eq!(Theme::Orange.effective(Some(OsStr::new("1"))), Theme::Mono);
        assert_eq!(Icons::from_name("nerd"), Some(Icons::Nerd));
        assert_eq!(Icons::from_name("emoji"), None);
        assert_eq!(Icons::from_name("default"), Some(Icons::Nerd));
        assert_eq!(Icons::default(), Icons::Nerd);
        assert_eq!(Icons::Nerd.effective(true), Icons::Nerd);
        assert_eq!(Icons::Nerd.effective(false), Icons::Ascii);
        assert_eq!(Icons::Unicode.effective(false), Icons::Ascii);
        assert_eq!(Theme::Light.effective(None), Theme::Light);
        assert_eq!(Theme::Light.effective(Some(OsStr::new(""))), Theme::Light);
        assert_eq!(Theme::Light.effective(Some(OsStr::new("1"))), Theme::Mono);
    }

    #[test]
    fn locale_detection() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| OsString::from(*v))
            }
        };
        assert!(locale_is_utf8(env(&[("LANG", "en_US.UTF-8")])));
        assert!(locale_is_utf8(env(&[
            ("LANG", "C"),
            ("LC_ALL", "nl_NL.utf8")
        ])));
        assert!(!locale_is_utf8(env(&[
            ("LANG", "nl_NL.UTF-8"),
            ("LC_ALL", "C")
        ])));
        assert!(!locale_is_utf8(env(&[("LC_CTYPE", "POSIX")])));
        assert!(!locale_is_utf8(env(&[])));
        assert!(locale_is_utf8(env(&[
            ("LC_ALL", ""),
            ("LANG", "de_DE.UTF-8")
        ])));
    }

    #[test]
    fn ascii_fallback() {
        for c in "█▉▌▍▏╭╮╰╯┬─━╸│┃▸▪●•≥·…↑↓←→✓⠋⠙ëé日≡♪▶▣▤".chars()
        {
            assert!(ascii(c).is_ascii(), "{c}");
        }
        assert_eq!(ascii('█'), '#');
        assert_eq!(ascii('╭'), '+');
        assert_eq!(ascii('ë'), 'e');
    }

    #[test]
    fn look_names_read_back_and_flat_is_the_default() {
        for l in [Look::Flat, Look::Boxed] {
            assert_eq!(Look::from_name(l.name()), Some(l));
            l.set_current();
            assert_eq!(Look::current(), l);
        }
        assert_eq!(Look::from_name("kader"), Some(Look::Boxed));
        assert_eq!(Look::from_name("round"), None);
        assert_eq!(Look::default(), Look::Flat);
        Look::Flat.set_current();
    }

    #[test]
    fn mapping() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 3, 1));
        buf[(0, 0)].set_fg(Color::Yellow).set_bg(Color::DarkGray);
        buf[(1, 0)].set_style(Style::new().red().add_modifier(KEPT));
        let mut mono = buf.clone();
        for c in &mut mono.content {
            c.fg = map(c.fg, Theme::Mono, false);
            c.bg = map(c.bg, Theme::Mono, false);
        }
        assert!(
            mono.content
                .iter()
                .all(|c| c.fg == Color::Reset && c.bg == Color::Reset)
        );
        assert!(
            mono[(1, 0)].modifier.contains(KEPT),
            "selection stays visible"
        );
        assert_eq!(map(Color::Yellow, Theme::Light, false), Color::Indexed(130));
        assert_eq!(map(Color::Cyan, Theme::Light, false), Color::Indexed(23));
        assert_eq!(map(Color::Black, Theme::Light, false), Color::Black);
        assert_eq!(map(Color::Yellow, Theme::Standard, false), Color::Yellow);
        assert_eq!(map(Color::Blue, Theme::Orange, false), Color::Indexed(208));
        assert_eq!(map(Color::Yellow, Theme::Orange, false), Color::Yellow);
        assert_eq!(map(Color::Blue, Theme::Standard, false), Color::Blue);
        // The dark orange bar only with 24-bit colors.
        assert_eq!(map(Color::DarkGray, Theme::Orange, false), Color::DarkGray);
        assert_eq!(map(Color::DarkGray, Theme::Orange, true), ORANGE_BAR);
    }

    #[test]
    fn own_color_themes_paint_every_cell_and_never_send_24_bit_unasked() {
        let names = ["nord", "gruvbox", "catppuccin-mocha", "tokyo-night"];
        for name in names {
            let t = Theme::from_name(name).unwrap();
            assert_eq!(t.name(), name);
            assert!(t.own_colors());
            for depth in [Depth::Indexed, Depth::True] {
                depth.set_current();
                t.set_current();
                let mut buf = Buffer::empty(Rect::new(0, 0, 4, 1));
                buf[(0, 0)].set_style(Style::new().add_modifier(Modifier::DIM));
                buf[(1, 0)].set_fg(role(Role::Danger));
                buf[(2, 0)].set_fg(Color::Black).set_bg(role(Role::Warn));
                apply(&mut buf);
                let rgb = |c: Color| matches!(c, Color::Rgb(..));
                let idx = |c: Color| matches!(c, Color::Indexed(_));
                for c in &buf.content {
                    assert!(
                        c.fg != Color::Reset && c.bg != Color::Reset,
                        "{name}: {c:?}"
                    );
                    let ok = if depth == Depth::True {
                        rgb(c.fg) && rgb(c.bg)
                    } else {
                        idx(c.fg) && idx(c.bg)
                    };
                    assert!(ok, "{name} {depth:?}: {c:?}");
                }
                assert!(
                    !buf[(0, 0)].modifier.contains(Modifier::DIM),
                    "dim is a color"
                );
                assert_eq!(buf[(2, 0)].fg, buf[(3, 0)].bg, "badge text = background");
            }
        }
        Depth::Indexed.set_current();
        Theme::Standard.set_current();
        assert_eq!(
            role(Role::Surface),
            Color::Reset,
            "terminal themes paint no surface"
        );
    }

    #[test]
    fn the_selected_row_is_a_readable_tint_of_the_accent() {
        use crate::core::system_theme::ratio;
        Depth::True.set_current();
        for name in ["nord", "gruvbox", "catppuccin-mocha", "tokyo-night"] {
            Theme::from_name(name).unwrap().set_current();
            let p = palette().unwrap();
            let Color::Rgb(r, g, b) = tint() else {
                panic!("{name}: no 24-bit tint");
            };
            let c = u32::from_be_bytes([0, r, g, b]);
            assert!(ratio(p.rgb[TEXT], c) >= 4.5, "{name}: text");
            assert!(ratio(p.rgb[ACCENT], c) >= 4.5, "{name}: accent");
            assert_ne!(c, p.rgb[BG], "{name}: a tint, not the background");
        }
        // 256 colors: the palette's own selection index.
        Depth::Indexed.set_current();
        Theme::Nord.set_current();
        assert_eq!(tint(), Color::Indexed(PALETTES[0].indexed[SEL]));
        // Terminal themes keep the terminal's gray band (orange: dark orange).
        Theme::Standard.set_current();
        assert_eq!(highlight(), Style::new().bg(Color::DarkGray));
        assert_eq!(keycap(), Style::new().bg(Color::DarkGray));
        assert_eq!(rule(), Style::new().fg(Color::Indexed(239)));
        Theme::Light.set_current();
        assert_eq!(rule(), Style::new().fg(Color::Indexed(250)));
        Theme::Mono.set_current();
        assert_eq!(rule(), Style::new().add_modifier(Modifier::DIM));
        assert_eq!(highlight(), Style::new().reversed());
        Theme::Standard.set_current();
        Depth::Ansi16.set_current();
        assert_eq!(rule(), Style::new().add_modifier(Modifier::DIM));
        Depth::Indexed.set_current();
    }

    #[test]
    fn the_color_depth_comes_from_colorterm_and_term() {
        let d =
            |c: Option<&str>, t: Option<&str>| Depth::detect(c.map(OsStr::new), t.map(OsStr::new));
        assert_eq!(d(Some("truecolor"), Some("xterm-kitty")), Depth::True);
        assert_eq!(d(Some("24bit"), None), Depth::True);
        assert_eq!(d(None, Some("xterm-256color")), Depth::Indexed);
        assert_eq!(d(Some(""), Some("tmux-256color")), Depth::Indexed);
        assert_eq!(d(None, Some("linux")), Depth::Ansi16);
        assert_eq!(d(None, None), Depth::Ansi16);
        // 16 colors: a theme with its own colors falls back to default.
        Depth::Ansi16.set_current();
        assert_eq!(Theme::Nord.effective(None), Theme::Standard);
        assert_eq!(Theme::Orange.effective(None), Theme::Orange);
        Depth::Indexed.set_current();
        assert_eq!(Theme::Nord.effective(None), Theme::Nord);
        assert_eq!(Theme::Nord.effective(Some(OsStr::new("1"))), Theme::Mono);
    }
}
