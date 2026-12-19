//! `theme = system`: the colors of the desktop. Omarchy writes the active
//! theme to `$XDG_STATE_HOME/omarchy/current/theme/colors.toml` (default
//! `~/.local/state/...`) and writes it again when the theme changes.
//!
//! The file is read strictly: opened with `O_NOFOLLOW` (and `O_NONBLOCK`,
//! so a FIFO cannot hang the screen), it must be a regular file owned by
//! the user, at most 16 KiB of UTF-8; only `key = "#rrggbb"` lines count.
//! The colors become a [`Palette`] that passes the same contrast gate as
//! the built-in themes (roles under it are moved towards the text color).
//! Anything wrong: the default theme is used, with one message.
//! [`Follow::poll`] looks at the file at most once a second (one `statx`)
//! and reads it again when it changed.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, fstat, openat, statat};

use crate::core::theme::{self, Palette, Theme};

/// The largest colors file read.
const MAX_SIZE: u64 = 16 * 1024;
/// How often [`Follow::poll`] looks at the file.
pub const POLL: Duration = Duration::from_secs(1);

/// Where Omarchy keeps the colors of the active theme.
pub fn colors_path(state: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let base = match state.map(PathBuf::from).filter(|p| p.is_absolute()) {
        Some(s) => s,
        None => PathBuf::from(home.filter(|h| !h.is_empty())?).join(".local/state"),
    };
    base.is_absolute()
        .then(|| base.join("omarchy/current/theme/colors.toml"))
}

/// The colors file, read by the rules above.
pub fn read(path: &Path) -> Result<String, String> {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    let fd = openat(CWD, path, flags, Mode::empty()).map_err(|e| match e {
        rustix::io::Errno::LOOP => "the colors file is a symbolic link".to_owned(),
        rustix::io::Errno::NOENT => "no desktop colors file (Omarchy)".to_owned(),
        e => format!("cannot open the colors file: {e}"),
    })?;
    let st = fstat(&fd).map_err(|e| e.to_string())?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err("the colors file is not a regular file".to_owned());
    }
    if st.st_uid != rustix::process::geteuid().as_raw() {
        return Err("the colors file belongs to another user".to_owned());
    }
    let mut text = String::new();
    std::fs::File::from(fd)
        .take(MAX_SIZE + 1)
        .read_to_string(&mut text)
        .map_err(|_| "the colors file is not readable text".to_owned())?;
    if text.len() as u64 > MAX_SIZE {
        return Err("the colors file is larger than 16 KiB".to_owned());
    }
    Ok(text)
}

/// The colors the theme is built from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Colors {
    pub background: Option<u32>,
    pub foreground: Option<u32>,
    pub accent: Option<u32>,
    pub selection: Option<u32>,
    pub muted: Option<u32>,
    pub dark_background: Option<u32>,
    pub lighter_background: Option<u32>,
    pub red: Option<u32>,
    pub green: Option<u32>,
    pub yellow: Option<u32>,
    pub blue: Option<u32>,
    pub magenta: Option<u32>,
    pub cyan: Option<u32>,
    pub orange: Option<u32>,
}

/// `key = "#rrggbb"` lines; anything else (comments, tables, other keys
/// and values) is left alone. The last line of a key counts.
pub fn parse(text: &str) -> Colors {
    let mut c = Colors::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Some(rgb) = hex(value.trim()) else {
            continue;
        };
        let slot = match key.trim() {
            "background" => &mut c.background,
            "foreground" => &mut c.foreground,
            "accent" => &mut c.accent,
            "selection" => &mut c.selection,
            "muted" => &mut c.muted,
            "dark_background" => &mut c.dark_background,
            "lighter_background" => &mut c.lighter_background,
            "red" => &mut c.red,
            "green" => &mut c.green,
            "yellow" => &mut c.yellow,
            "blue" => &mut c.blue,
            "magenta" => &mut c.magenta,
            "cyan" => &mut c.cyan,
            "orange" => &mut c.orange,
            _ => continue,
        };
        *slot = Some(rgb);
    }
    c
}

/// `"#rrggbb"` exactly (quotes included, either case).
fn hex(value: &str) -> Option<u32> {
    let digits = value.strip_prefix("\"#")?.strip_suffix('"')?;
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// The theme built from `c`, passing the contrast gate.
pub fn build(c: &Colors) -> Result<Palette, String> {
    let need = |v: Option<u32>, key: &str| v.ok_or(format!("the colors file has no {key}"));
    let bg = need(c.background, "background")?;
    let text = need(c.foreground, "foreground")?;
    let accent = need(c.accent, "accent")?;
    let sel = need(c.selection, "selection")?;
    if ratio(text, bg) < 4.5 {
        return Err("the desktop text color is too faint on its background".to_owned());
    }
    let mut p = [0u32; 15];
    p[theme::BG] = bg;
    p[theme::SURFACE] = c.dark_background.or(c.lighter_background).unwrap_or(bg);
    p[theme::SEL] = sel;
    p[theme::TEXT] = text;
    p[theme::BORDER] = c.muted.unwrap_or(sel);
    p[theme::DIM] = c.muted.unwrap_or(text);
    p[theme::ACCENT] = accent;
    p[theme::DIR] = c.blue.unwrap_or(accent);
    p[theme::LINK] = c.magenta.unwrap_or(accent);
    p[theme::YELLOW] = c.yellow.unwrap_or(accent);
    p[theme::DANGER] = c.red.unwrap_or(accent);
    p[theme::GREEN] = c.green.unwrap_or(accent);
    p[theme::ARCHIVE] = c.orange.or(c.red).unwrap_or(accent);
    p[theme::IMAGE] = c.cyan.unwrap_or(text);
    p[theme::MEDIA] = c.cyan.unwrap_or(text);
    // The bar must stand out from the background and the surface.
    let mut t = 0.0;
    while (ratio(p[theme::SEL], bg) < 1.2 || ratio(p[theme::SEL], p[theme::SURFACE]) < 1.2)
        && t < 1.0
    {
        t += 0.02;
        p[theme::SEL] = mix(sel, text, t);
    }
    if ratio(text, p[theme::SEL]) < 4.5 {
        return Err("the desktop selection color hides the text".to_owned());
    }
    for slot in theme::BORDER..p.len() {
        let start = p[slot];
        let mut t = 0.0;
        while !passes(&p, slot, p[slot]) && t < 1.0 {
            t += 0.02;
            p[slot] = mix(start, text, t);
        }
        if !passes(&p, slot, p[slot]) {
            p[slot] = text;
        }
    }
    let mut indexed = [0u8; 15];
    let mut q = [0u32; 15];
    for slot in 0..p.len() {
        let (i, rgb) = nearest(p[slot], |rgb| slot <= theme::SEL || passes(&q, slot, rgb));
        indexed[slot] = i;
        q[slot] = rgb;
    }
    Ok(Palette { rgb: p, indexed })
}

/// The contrast gate of the themes with own colors (WCAG 2.x): text roles
/// 4.5 on the background and the surface, text and accent 4.5 on the bar,
/// kind icons 3.0 on the bar, the border 3.0, badges (background color on
/// warn and danger) 4.5.
pub fn passes(p: &[u32; 15], slot: usize, rgb: u32) -> bool {
    use theme::{
        ACCENT, ARCHIVE, BG, BORDER, DANGER, DIR, GREEN, IMAGE, LINK, MEDIA, SEL, SURFACE, TEXT,
        YELLOW,
    };
    if slot == BORDER {
        return ratio(rgb, p[BG]) >= 3.0;
    }
    if ratio(rgb, p[BG]) < 4.5 || ratio(rgb, p[SURFACE]) < 4.5 {
        return false;
    }
    if (slot == TEXT || slot == ACCENT) && ratio(rgb, p[SEL]) < 4.5 {
        return false;
    }
    let icon = matches!(slot, DIR | LINK | YELLOW | GREEN | ARCHIVE | IMAGE | MEDIA);
    if icon && ratio(rgb, p[SEL]) < 3.0 {
        return false;
    }
    !matches!(slot, YELLOW | DANGER) || ratio(p[BG], rgb) >= 4.5
}

fn channel(rgb: u32, shift: u32) -> f64 {
    f64::from((rgb >> shift) & 0xff)
}

fn luminance(rgb: u32) -> f64 {
    let lin = |c: f64| {
        let c = c / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(channel(rgb, 16)) + 0.7152 * lin(channel(rgb, 8)) + 0.0722 * lin(channel(rgb, 0))
}

/// WCAG contrast ratio of two colors (1 to 21).
pub fn ratio(a: u32, b: u32) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn mix(a: u32, b: u32, t: f64) -> u32 {
    let one = |shift| {
        let (x, y) = (channel(a, shift), channel(b, shift));
        ((x + (y - x) * t).round() as u32) << shift
    };
    one(16) | one(8) | one(0)
}

/// The xterm 256-color palette entry `i` (16 to 255).
fn xterm(i: u8) -> u32 {
    const LEVELS: [u32; 6] = [0, 95, 135, 175, 215, 255];
    if i >= 232 {
        let v = 8 + 10 * u32::from(i - 232);
        return v << 16 | v << 8 | v;
    }
    let n = u32::from(i - 16);
    LEVELS[(n / 36) as usize] << 16 | LEVELS[(n / 6 % 6) as usize] << 8 | LEVELS[(n % 6) as usize]
}

/// The nearest 256-color index (16 to 255) to `rgb` that `ok` accepts;
/// the nearest at all when none does.
fn nearest(rgb: u32, ok: impl Fn(u32) -> bool) -> (u8, u32) {
    let dist = |x: u32| {
        [16, 8, 0]
            .iter()
            .map(|&s| (channel(x, s) - channel(rgb, s)).powi(2))
            .sum::<f64>()
    };
    let mut all: Vec<u8> = (16..=255).collect();
    all.sort_by(|a, b| dist(xterm(*a)).total_cmp(&dist(xterm(*b))));
    let i = all
        .iter()
        .copied()
        .find(|&i| ok(xterm(i)))
        .unwrap_or(all[0]);
    (i, xterm(i))
}

/// What changing the file looks like from outside: one `statx`.
type Ident = (u64, u64, i64, i64, i64);

fn ident(path: &Path) -> Option<Ident> {
    let st = statat(CWD, path, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    Some((
        st.st_dev,
        st.st_ino,
        st.st_size,
        st.st_mtime,
        st.st_mtime_nsec as i64,
    ))
}

/// `theme = system` in use: follows the colors file.
#[derive(Debug)]
pub struct Follow {
    path: Option<PathBuf>,
    ident: Option<Ident>,
    checked: Instant,
    /// The last read failed (its message was shown once).
    failed: bool,
}

impl Follow {
    pub fn new(path: Option<PathBuf>) -> Follow {
        Follow {
            path,
            ident: None,
            checked: Instant::now(),
            failed: false,
        }
    }

    /// Read the file and use its colors (or the default theme); the
    /// message when it goes wrong for the first time.
    pub fn load(&mut self) -> Option<String> {
        let built = match &self.path {
            None => Err("no place for the desktop colors (HOME is not set)".to_owned()),
            Some(p) => {
                self.ident = ident(p);
                read(p).and_then(|text| build(&parse(&text)))
            }
        };
        match built {
            Ok(palette) => {
                theme::set_system(palette);
                Theme::System.set_current();
                self.failed = false;
                None
            }
            Err(why) => {
                Theme::Standard.set_current();
                let first = !self.failed;
                self.failed = true;
                first.then(|| format!("theme system: {why}; default is used"))
            }
        }
    }

    /// At most once per [`POLL`]: `Some` when the file changed and was read
    /// again (redraw), with a message when that went wrong.
    pub fn poll(&mut self, now: Instant) -> Option<Option<String>> {
        if now.duration_since(self.checked) < POLL {
            return None;
        }
        self.checked = now;
        let now_ident = self.path.as_deref().and_then(ident);
        if now_ident == self.ident {
            return None;
        }
        Some(self.load())
    }
}

/// Use theme `t` (as configured): `NO_COLOR`, a 16-color terminal and
/// `system` decided here. Sets `follow` for `system`; the message to show.
pub fn use_theme(t: Theme, follow: &mut Option<Follow>) -> Option<String> {
    *follow = None;
    let used = t.effective(std::env::var_os("NO_COLOR").as_deref());
    if used == Theme::System {
        let mut f = Follow::new(colors_path(
            std::env::var_os("XDG_STATE_HOME"),
            std::env::var_os("HOME"),
        ));
        let note = f.load();
        *follow = Some(f);
        return note;
    }
    used.set_current();
    (t.own_colors() && used == Theme::Standard).then(|| {
        format!(
            "theme {} needs 256 colors; this terminal reports 16: default is used",
            t.name()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    /// The user's Omarchy theme (Miasma) when this was written.
    pub(crate) const MIASMA: &str = "mode = \"dark\"\n\naccent = \"#e68e0d\"\nselection = \"#2a2a2a\"\nmuted = \"#333333\"\n\nbackground = \"#121212\"\ndark_background = \"#0d0d0d\"\ndarker_background = \"#090909\"\nlighter_background = \"#1e1e1e\"\n\nforeground = \"#bebebe\"\ndark_foreground = \"#555555\"\nlight_foreground = \"#8a8a8d\"\nbright_foreground = \"#bebebe\"\n\nred = \"#D35F5F\"\nyellow = \"#b91c1c\"\norange = \"#c63d3d\"\ngreen = \"#FFC107\"\ncyan = \"#bebebe\"\nblue = \"#e68e0d\"\nmagenta = \"#D35F5F\"\nbrown = \"#631e1e\"\n";

    fn gate_holds(p: &Palette) {
        let mut q = [0u32; 15];
        for (slot, i) in p.indexed.iter().enumerate() {
            q[slot] = xterm(*i);
        }
        for colors in [&p.rgb, &q] {
            for slot in theme::BORDER..15 {
                assert!(
                    passes(colors, slot, colors[slot]),
                    "slot {slot}: {colors:06x?}"
                );
            }
            assert!(ratio(colors[theme::SEL], colors[theme::BG]) >= 1.2);
            assert!(ratio(colors[theme::SEL], colors[theme::SURFACE]) >= 1.2);
        }
    }

    #[test]
    fn only_quoted_hex_colors_count_and_the_last_line_wins() {
        let c = parse(
            "# comment\n[colors]\nbackground = \"#121212\"\nforeground = \"#BEBEBE\"\n\
             accent = #e68e0d\nselection = \"#2a2a2\"\nred = \"#gggggg\"\nblue = 'x'\n\
             green = \"#00ff00\" # trailing\nmagenta = \"#123456\"\nmagenta = \"#654321\"\n\
             unknown = \"#ffffff\"\n",
        );
        assert_eq!(c.background, Some(0x121212));
        assert_eq!(c.foreground, Some(0xbebebe));
        assert_eq!(
            (c.accent, c.selection, c.red, c.blue),
            (None, None, None, None)
        );
        assert_eq!(c.green, None, "nothing may follow the value");
        assert_eq!(c.magenta, Some(0x654321));
        assert!(build(&c).unwrap_err().contains("accent"));
    }

    #[test]
    fn the_desktop_theme_passes_the_gate_after_lifting_faint_colors() {
        let p = build(&parse(MIASMA)).unwrap();
        gate_holds(&p);
        // Kept as they are: background, text, accent.
        assert_eq!(
            (p.rgb[theme::BG], p.rgb[theme::TEXT], p.rgb[theme::ACCENT]),
            (0x121212, 0xbebebe, 0xe68e0d)
        );
        // Miasma's "yellow" (#b91c1c) is too faint on #121212: lifted.
        assert_ne!(p.rgb[theme::YELLOW], 0xb91c1c);
        // A light theme works the same way.
        let light = "background = \"#fafafa\"\nforeground = \"#202020\"\naccent = \"#0066cc\"\n\
                     selection = \"#dddddd\"\nyellow = \"#ffee00\"\nred = \"#ff4444\"\n";
        gate_holds(&build(&parse(light)).unwrap());
        // Unreadable text: refused, not lifted.
        let faint = "background = \"#202020\"\nforeground = \"#303030\"\naccent = \"#ff0000\"\nselection = \"#404040\"\n";
        assert!(build(&parse(faint)).unwrap_err().contains("too faint"));
    }

    #[test]
    fn reading_refuses_links_fifos_big_files_and_folders_without_hanging() {
        let t = TestDir::new();
        t.write("ok/colors.toml", MIASMA.as_bytes());
        assert!(read(&t.path("ok/colors.toml")).is_ok());
        std::os::unix::fs::symlink(t.path("ok/colors.toml"), t.path("link.toml")).unwrap();
        assert!(
            read(&t.path("link.toml"))
                .unwrap_err()
                .contains("symbolic link")
        );
        t.write("big.toml", &vec![b'#'; 16 * 1024 + 1]);
        assert!(read(&t.path("big.toml")).unwrap_err().contains("16 KiB"));
        t.write("edge.toml", &vec![b'#'; 16 * 1024]);
        assert!(read(&t.path("edge.toml")).is_ok());
        rustix::fs::mknodat(
            CWD,
            t.path("fifo.toml"),
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        assert!(
            read(&t.path("fifo.toml"))
                .unwrap_err()
                .contains("not a regular file")
        );
        assert!(
            read(&t.path("ok"))
                .unwrap_err()
                .contains("not a regular file")
        );
        t.write("bin.toml", b"\xff\xfe");
        assert!(read(&t.path("bin.toml")).unwrap_err().contains("text"));
        assert!(
            read(&t.path("none.toml"))
                .unwrap_err()
                .contains("no desktop colors")
        );
    }

    #[test]
    fn the_path_follows_xdg_state_home_or_home() {
        let p =
            |s: Option<&str>, h: Option<&str>| colors_path(s.map(Into::into), h.map(Into::into));
        assert_eq!(
            p(Some("/st"), Some("/h")),
            Some(PathBuf::from("/st/omarchy/current/theme/colors.toml"))
        );
        assert_eq!(
            p(Some("rel"), Some("/h")),
            Some(PathBuf::from(
                "/h/.local/state/omarchy/current/theme/colors.toml"
            ))
        );
        assert_eq!(p(None, Some("relative")), None);
        assert_eq!(p(None, None), None);
    }

    #[test]
    fn a_changed_file_is_read_again_and_a_bad_one_means_default_once() {
        let t = TestDir::new();
        let file = t.path("colors.toml");
        t.write("colors.toml", MIASMA.as_bytes());
        let mut f = Follow::new(Some(file.clone()));
        assert_eq!(f.load(), None);
        assert_eq!(Theme::current(), Theme::System);
        let start = f.checked;
        // Nothing changed, or asked too soon: nothing to do.
        assert_eq!(f.poll(start + POLL), None);
        let other = MIASMA.replace("#e68e0d", "#3388ff");
        std::fs::write(t.path("new.toml"), other).unwrap();
        std::fs::rename(t.path("new.toml"), &file).unwrap();
        assert_eq!(f.poll(start + POLL + POLL / 2), None, "once a second");
        assert_eq!(f.poll(start + POLL * 2), Some(None));
        // The new colors are used (the accent as the gate made it).
        let want = build(&parse(&MIASMA.replace("#e68e0d", "#3388ff"))).unwrap();
        let [_, r, g, b] = want.rgb[theme::ACCENT].to_be_bytes();
        Depth::True.set_current();
        assert_eq!(
            theme::role(theme::Role::Accent),
            ratatui::style::Color::Rgb(r, g, b)
        );
        assert_ne!(want.rgb[theme::ACCENT], 0xe68e0d);
        Depth::Indexed.set_current();
        // Replaced by a link: default, one message, then quiet.
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(t.path("elsewhere"), &file).unwrap();
        let note = f.poll(start + POLL * 3).unwrap().unwrap();
        assert!(
            note.contains("symbolic link") && note.contains("default"),
            "{note}"
        );
        assert_eq!(Theme::current(), Theme::Standard);
        std::fs::remove_file(&file).unwrap();
        t.write("colors.toml", b"background = \"#000000\"\n");
        assert_eq!(f.poll(start + POLL * 4), Some(None), "no second message");
        // Good again: back to the desktop colors.
        t.write("colors.toml", MIASMA.as_bytes());
        assert_eq!(f.poll(start + POLL * 5), Some(None));
        assert_eq!(Theme::current(), Theme::System);
        Theme::Standard.set_current();
    }

    use crate::core::theme::Depth;
}
