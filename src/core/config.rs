//! Settings from `~/.config/cakefs/config` (or
//! `$XDG_CONFIG_HOME/cakefs/config`): simple `key = value` lines.
//!
//! A missing file means the defaults; a broken one means the defaults for
//! what is broken, plus one message. Command line options win over the
//! file. The older Dutch keys and values (`sorteren = naam`, `thema =
//! licht`, ...) are still accepted.
//!
//! The program changes this file in two cases only: `P` in Files adds or
//! removes a `pin = <folder>` line, after a question ([`set_pin`]), and
//! the Settings screen in Files (`,`) sets one `key = value` line
//! ([`set_setting`]). The file is then written anew next to the old one
//! and renamed over it; every other line stays byte for byte. It is
//! created (mode 0600) only then.
//!
//! The program's old name was Storage Manager: while `cakefs/config` does
//! not exist, `storage-manager/config` in the same place is read instead,
//! and the first change starts the new file from its text. The old file
//! is never written or removed.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use rustix::fs::{
    AtFlags, CWD, FileType, Mode, OFlags, RenameFlags, fchmod, fsync, mkdirat, openat, renameat,
    renameat_with, statx, unlinkat,
};
use rustix::io::Errno;

use crate::core::entry::Done;
use crate::core::fsops::{self, NOFOLLOW, STAT_MASK};
use crate::core::log::{Edit, Log};
use crate::core::prefs::{Prefs, SidebarMode, StartView, Units};
use crate::core::theme::{Icons, Look, Theme};
use crate::files::tree::Order;
use crate::storage::browser::SortKey;

/// Larger files are not read at all.
const MAX_BYTES: u64 = 64 * 1024;
/// Most pins read from the file, or kept when pinning.
pub const MAX_PINS: usize = 256;
/// Longest pin path, in bytes.
const MAX_PIN: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub sort: SortKey,
    /// `hidden = yes/no` for both views; not set: Files hides hidden
    /// entries, Storage shows them.
    pub show_hidden: Option<bool>,
    pub apparent_size: bool,
    pub one_file_system: bool,
    pub theme: Theme,
    /// Files view: folders before files (default: mixed, by name).
    pub dirs_first: bool,
    /// Pinned folders (`pin = <path>`), in file order, without doubles.
    pub pins: Vec<PathBuf>,
    /// File icons in Files (`icons = unicode|nerd|ascii`).
    pub icons: Icons,
    /// The terminal for `t` (`terminal = <program>`, kept as written).
    pub terminal: Option<String>,
    /// The program that opens files (`opener = <program>`, kept as
    /// written; `None`: `xdg-open`).
    pub opener: Option<String>,
    /// Mouse in Files and Storage (`mouse = on|off`, default on).
    pub mouse: bool,
    /// The look of the lists in Files (`look = flat|boxed`).
    pub look: Look,
    /// Other keys for actions (`key.<action> = <key>, ...`).
    pub keys: crate::core::keys::Keymap,
    /// Units, dates, size colors, disk bars, wheel, double click, sidebar
    /// width.
    pub prefs: Prefs,
    /// How Files sorts at the start (`files-sort`, `files-reverse`).
    pub files_sort: Order,
    pub files_reverse: bool,
    /// The sidebar (`auto`: by the screen size) and the preview pane of
    /// Files at the start.
    pub sidebar: SidebarMode,
    pub preview: bool,
    /// `history = on|off`: keep the scan history for `n` (see
    /// [`crate::storage::history`]).
    pub history: bool,
    /// `start-view = files|storage`.
    pub start_view: StartView,
    /// `start = <folder>`: where Files starts (kept as written).
    pub start: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            sort: SortKey::Size,
            show_hidden: None,
            apparent_size: false,
            one_file_system: false,
            theme: Theme::Standard,
            dirs_first: false,
            pins: Vec::new(),
            icons: Icons::Nerd,
            terminal: None,
            opener: None,
            mouse: true,
            look: Look::Flat,
            keys: crate::core::keys::Keymap::default(),
            prefs: Prefs::default(),
            files_sort: Order::Name,
            files_reverse: false,
            sidebar: SidebarMode::Auto,
            preview: false,
            history: true,
            start_view: StartView::Files,
            start: None,
        }
    }
}

/// The config folder's name.
const FOLDER: &str = "cakefs";
/// The folder of the program's old name: read while the new file is
/// missing, never written.
const OLD_FOLDER: &str = "storage-manager";

/// Where the file lives: `$XDG_CONFIG_HOME` (if absolute) or `~/.config`.
pub fn default_path(xdg: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let base = match xdg.map(PathBuf::from) {
        Some(x) if x.is_absolute() => x,
        _ => PathBuf::from(home.filter(|h| !h.is_empty())?).join(".config"),
    };
    Some(base.join(FOLDER).join("config"))
}

/// The old name's file next to `path` (`<base>/storage-manager/config` for
/// `<base>/cakefs/config`); `None` for a file in any other folder.
fn old_path(path: &Path) -> Option<PathBuf> {
    let (base, folder, name) = place(path)?;
    (folder == FOLDER).then(|| base.join(OLD_FOLDER).join(name))
}

/// Read the user's config file. Returns the settings and at most one message.
pub fn load() -> (Config, Option<String>) {
    match default_path(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    ) {
        Some(path) => load_from(&path),
        None => (Config::default(), None),
    }
}

pub fn load_from(path: &std::path::Path) -> (Config, Option<String>) {
    let (config, problems) = load_all(path);
    let message = problems.first().map(|first| {
        if first.starts_with("Config file ignored") {
            return first.clone();
        }
        let more = match problems.len() {
            1 => String::new(),
            n => format!(" (and {} more: Settings, Config file)", n - 1),
        };
        format!("Config file: {first}{more}; the defaults apply there")
    });
    (config, message)
}

/// The config file `path` and every problem in it (one when it cannot be
/// used at all), for the start and the Settings screen.
pub fn load_all(path: &std::path::Path) -> (Config, Vec<String>) {
    let fail = |why: String| {
        (
            Config::default(),
            vec![format!("Config file ignored: {why}; using the defaults")],
        )
    };
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Only one step back: the old file has no old file of its own.
            return match old_path(path) {
                Some(old) => load_all(&old),
                None => (Config::default(), Vec::new()),
            };
        }
        Err(e) => return fail(e.to_string()),
    };
    // Never open a fifo or device: that could block or have side effects.
    if !meta.is_file() {
        return fail("not a regular file".to_owned());
    }
    if meta.len() > MAX_BYTES {
        return fail(format!("larger than {} KiB", MAX_BYTES / 1024));
    }
    let mut bytes = Vec::new();
    let read =
        std::fs::File::open(path).and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes));
    if let Err(e) = read {
        return fail(e.to_string());
    }
    if bytes.len() as u64 > MAX_BYTES {
        return fail(format!("larger than {} KiB", MAX_BYTES / 1024));
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return fail("not valid UTF-8 text".to_owned());
    };
    parse(&text)
}

/// Parse the file text. Unknown keys and bad values are reported (with
/// their line number) and leave that setting at its default.
pub fn parse(text: &str) -> (Config, Vec<String>) {
    let mut c = Config::default();
    let mut problems = Vec::new();
    let mut key_lines = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let n = i + 1;
        // `pin = <path>` takes the raw rest of the line: the path keeps its
        // case, and a `#` in a folder name is not a comment there.
        // `terminal = <program>` too: a program name or path keeps its case.
        if let Some(value) = raw_value(raw, "terminal") {
            match crate::files::terminal::program_text(value) {
                Ok(()) => c.terminal = Some(value.to_owned()),
                Err(why) => problems.push(format!("line {n}: the terminal {why}")),
            }
            continue;
        }
        if let Some(value) = raw_value(raw, "opener") {
            match crate::files::terminal::program_text(value) {
                Ok(()) => c.opener = Some(value.to_owned()),
                Err(why) => problems.push(format!("line {n}: the opener {why}")),
            }
            continue;
        }
        if let Some(value) = raw_value(raw, "start") {
            match pin_text(value) {
                Ok(()) => c.start = Some(value.to_owned()),
                Err(why) => problems.push(format!("line {n}: the start folder {why}")),
            }
            continue;
        }
        if let Some(value) = pin_value(raw) {
            match pin_text(value) {
                Ok(()) if c.pins.iter().any(|p| p.as_os_str() == value) => {}
                Ok(()) if c.pins.len() >= MAX_PINS => {
                    problems.push(format!("line {n}: more than {MAX_PINS} pins"));
                }
                Ok(()) => c.pins.push(PathBuf::from(value)),
                Err(why) => problems.push(format!("line {n}: the pin {why}")),
            }
            continue;
        }
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            problems.push(format!("line {n}: expected 'key = value'"));
            continue;
        };
        let key = key.trim().to_lowercase().replace('_', "-");
        // `key.<action> = <keys>`: the keys keep their case (d is not D).
        if let Some(action) = key.strip_prefix("key.") {
            key_lines.push(crate::core::keys::KeyLine {
                line: n,
                name: action.to_owned(),
                value: value.trim().trim_matches('"').to_owned(),
            });
            continue;
        }
        let value = value.trim().trim_matches('"').trim().to_lowercase();
        let ok = match key.as_str() {
            "sort" | "sorteren" => sort(&value).map(|v| c.sort = v),
            "hidden" | "verborgen" => boolean(&value).map(|v| c.show_hidden = Some(v)),
            "dirs-first" => boolean(&value).map(|v| c.dirs_first = v),
            "apparent-size" | "schijnbare-grootte" => boolean(&value).map(|v| c.apparent_size = v),
            "one-file-system" | "een-schijf" => boolean(&value).map(|v| c.one_file_system = v),
            "theme" | "thema" => Theme::from_name(&value).map(|v| c.theme = v),
            "icons" | "iconen" => Icons::from_name(&value).map(|v| c.icons = v),
            "mouse" | "muis" => boolean(&value).map(|v| c.mouse = v),
            "look" | "uiterlijk" => Look::from_name(&value).map(|v| c.look = v),
            "files-sort" => order(&value).map(|v| c.files_sort = v),
            "files-reverse" => boolean(&value).map(|v| c.files_reverse = v),
            "dates" => match value.as_str() {
                "relative" => Some(true),
                "fixed" => Some(false),
                _ => None,
            }
            .map(|v| c.prefs.relative_dates = v),
            "units" => Units::from_name(&value).map(|v| c.prefs.units = v),
            "size-colors" => boolean(&value).map(|v| c.prefs.size_colors = v),
            "disk-bars" => boolean(&value).map(|v| c.prefs.disk_bars = v),
            "sidebar" => match value.as_str() {
                "auto" => Some(SidebarMode::Auto),
                v => boolean(v).map(|on| {
                    if on {
                        SidebarMode::On
                    } else {
                        SidebarMode::Off
                    }
                }),
            }
            .map(|v| c.sidebar = v),
            "sidebar-width" => match value.as_str() {
                "auto" => Some(0),
                v => v
                    .parse()
                    .ok()
                    .filter(|w| crate::core::prefs::SIDEBAR.contains(w)),
            }
            .map(|v| c.prefs.sidebar_width = v),
            "preview" => boolean(&value).map(|v| c.preview = v),
            "history" => boolean(&value).map(|v| c.history = v),
            "start-view" => StartView::from_name(&value).map(|v| c.start_view = v),
            "scroll" => value
                .parse()
                .ok()
                .filter(|s| crate::core::prefs::SCROLL.contains(s))
                .map(|v| c.prefs.scroll = v),
            "double-click" => value
                .trim_end_matches("ms")
                .trim()
                .parse()
                .ok()
                .filter(|s| crate::core::prefs::DOUBLE_CLICK.contains(s))
                .map(|v| c.prefs.double_click_ms = v),
            _ => {
                problems.push(format!("line {n}: unknown key '{}'", clip(&key)));
                continue;
            }
        };
        if ok.is_none() {
            problems.push(format!(
                "line {n}: invalid value '{}' for {key}",
                clip(&value)
            ));
        }
    }
    c.keys = crate::core::keys::Keymap::build(&key_lines, &mut problems);
    // In file order (the key lines are checked last).
    problems.sort_by_key(|p| {
        p.strip_prefix("line ")
            .and_then(|r| r.split(':').next())
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(usize::MAX)
    });
    (c, problems)
}

/// The value of a `pin = <path>` line (any key case), spaces around it
/// removed; `None` for other lines.
fn pin_value(line: &str) -> Option<&str> {
    raw_value(line, "pin")
}

/// The raw value of a `<key> = <value>` line (any key case), spaces
/// around it removed; `None` for other lines.
fn raw_value<'a>(line: &'a str, wanted: &str) -> Option<&'a str> {
    let line = line.strip_suffix('\n').unwrap_or(line);
    let line = line.strip_suffix('\r').unwrap_or(line);
    let (key, value) = line.split_once('=')?;
    key.trim()
        .eq_ignore_ascii_case(wanted)
        .then(|| value.trim())
}

/// A path that can be a `pin` line: absolute, at most 4096 bytes, no
/// control character (a newline would start a new config line), no space
/// at either end (it would be lost when read back), no `.` or `..` part.
pub fn pin_text(path: &str) -> Result<(), &'static str> {
    if !path.starts_with('/') {
        return Err("is not an absolute path");
    }
    if path.len() > MAX_PIN {
        return Err("is longer than 4096 bytes");
    }
    if path.chars().any(char::is_control) {
        return Err("has a control character");
    }
    if path.trim() != path {
        return Err("starts or ends with a space");
    }
    if path.split('/').any(|p| p == "." || p == "..") {
        return Err("has a . or .. part");
    }
    Ok(())
}

/// `text` without the `pin` lines for exactly `dir`, plus (with `on`) one
/// `pin = <dir>` line at the end. Every other byte stays as it was.
pub fn with_pin(text: &str, dir: &str, on: bool) -> String {
    let mut out = String::with_capacity(text.len() + dir.len() + 8);
    for line in text.split_inclusive('\n') {
        if pin_value(line) != Some(dir) {
            out.push_str(line);
        }
    }
    if on {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("pin = ");
        out.push_str(dir);
        out.push('\n');
    }
    out
}

/// The config file as found before a change.
struct Current {
    text: String,
    /// (device, inode); `None` = no file yet.
    ident: Option<(u64, u64)>,
    /// Permission bits of the file.
    mode: u32,
}

/// Pin (`on`) or unpin folder `dir` in the config file `file`. A pin is the
/// real path (`canonicalize`), which must be a folder. Refused before the
/// log: a bad path, more than [`MAX_PINS`], a config file or config folder
/// that is a link (a dotfiles tool) or not yours. The file is written anew
/// (temporary file in the same folder, `fsync`, rename over the old one,
/// only if that is still the file read), every other line byte for byte.
/// Returns the pins in the file afterwards.
pub fn set_pin(
    log: &Log,
    file: &Path,
    dir: &Path,
    on: bool,
) -> Result<(Done, Vec<PathBuf>), String> {
    let not = if on { "Not pinned" } else { "Not unpinned" };
    let fail = |why: String| format!("{not}: {why}.");
    let dir = if on {
        let real = std::fs::canonicalize(dir).map_err(|e| fail(e.to_string()))?;
        if !real.is_dir() {
            return Err(fail("not a folder".to_owned()));
        }
        real
    } else {
        dir.to_owned()
    };
    let text = dir
        .to_str()
        .ok_or_else(|| fail("the path is not valid UTF-8 text".to_owned()))?;
    pin_text(text).map_err(|why| fail(format!("the path {why}")))?;
    let place = place(file).ok_or_else(|| fail("no place for the config file".to_owned()))?;
    let current = read_current(place.0, place.1, place.2).map_err(fail)?;
    let pins = parse(&current.text).0.pins;
    let pinned = pins.iter().any(|p| p == &dir);
    if !on && !pinned {
        return Err(fail("it is not pinned".to_owned()));
    }
    if on && !pinned && pins.len() >= MAX_PINS {
        return Err(fail(format!("there are already {MAX_PINS} pins")));
    }
    let new_text = with_pin(&current.text, text, on);
    let edit = if on { Edit::Pin } else { Edit::Unpin };
    match save(log, edit, &dir, None, place, &current, &new_text) {
        Ok(Done::DryRun) => Ok((Done::DryRun, pins)),
        Ok(done) => Ok((done, parse(&new_text).0.pins)),
        Err(Unsaved::Before(why)) => Err(fail(why)),
        Err(Unsaved::After(why)) => Err(why),
    }
}

/// A setting the Settings screen in Files changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Theme(Theme),
    Icons(Icons),
    /// `hidden = yes/no` (both views).
    Hidden(bool),
    /// `sort`: how Storage sorts.
    Sort(SortKey),
    /// `mouse = on|off`.
    Mouse(bool),
    /// `look = flat|boxed`.
    Look(Look),
    DirsFirst(bool),
    FilesSort(Order),
    FilesReverse(bool),
    /// `dates = relative|fixed` (true: relative).
    Dates(bool),
    Units(Units),
    SizeColors(bool),
    DiskBars(bool),
    Sidebar(SidebarMode),
    /// 0: auto.
    SidebarWidth(u8),
    Preview(bool),
    /// `history = on|off`.
    History(bool),
    StartView(StartView),
    Scroll(u8),
    DoubleClick(u16),
}

impl Setting {
    /// The key written.
    pub fn key(self) -> &'static str {
        match self {
            Setting::Theme(_) => "theme",
            Setting::Icons(_) => "icons",
            Setting::Hidden(_) => "hidden",
            Setting::Sort(_) => "sort",
            Setting::Mouse(_) => "mouse",
            Setting::Look(_) => "look",
            Setting::DirsFirst(_) => "dirs-first",
            Setting::FilesSort(_) => "files-sort",
            Setting::FilesReverse(_) => "files-reverse",
            Setting::Dates(_) => "dates",
            Setting::Units(_) => "units",
            Setting::SizeColors(_) => "size-colors",
            Setting::DiskBars(_) => "disk-bars",
            Setting::Sidebar(_) => "sidebar",
            Setting::SidebarWidth(_) => "sidebar-width",
            Setting::Preview(_) => "preview",
            Setting::History(_) => "history",
            Setting::StartView(_) => "start-view",
            Setting::Scroll(_) => "scroll",
            Setting::DoubleClick(_) => "double-click",
        }
    }

    /// The value written (read back by [`parse`] as the same setting).
    pub fn value(self) -> String {
        let on = |b: bool| if b { "on" } else { "off" };
        match self {
            Setting::Theme(t) => t.name().to_owned(),
            Setting::Icons(i) => i.name().to_owned(),
            Setting::Hidden(true) => "yes".to_owned(),
            Setting::Hidden(false) => "no".to_owned(),
            Setting::Sort(s) => s.label().to_owned(),
            Setting::Mouse(b)
            | Setting::DirsFirst(b)
            | Setting::FilesReverse(b)
            | Setting::SizeColors(b)
            | Setting::DiskBars(b)
            | Setting::Preview(b)
            | Setting::History(b) => on(b).to_owned(),
            Setting::Sidebar(s) => s.name().to_owned(),
            Setting::Look(l) => l.name().to_owned(),
            Setting::FilesSort(o) => o.label().to_owned(),
            Setting::Dates(true) => "relative".to_owned(),
            Setting::Dates(false) => "fixed".to_owned(),
            Setting::Units(u) => u.name().to_owned(),
            Setting::SidebarWidth(0) => "auto".to_owned(),
            Setting::SidebarWidth(w) => w.to_string(),
            Setting::StartView(v) => v.name().to_owned(),
            Setting::Scroll(n) => n.to_string(),
            Setting::DoubleClick(ms) => ms.to_string(),
        }
    }

    /// Every key [`parse`] reads for it (after its lowercase and `_` to
    /// `-` step).
    fn keys(self) -> &'static [&'static str] {
        match self {
            Setting::Theme(_) => &["theme", "thema"],
            Setting::Icons(_) => &["icons", "iconen"],
            Setting::Hidden(_) => &["hidden", "verborgen"],
            Setting::Sort(_) => &["sort", "sorteren"],
            Setting::Mouse(_) => &["mouse", "muis"],
            Setting::Look(_) => &["look", "uiterlijk"],
            Setting::DirsFirst(_) => &["dirs-first"],
            Setting::FilesSort(_) => &["files-sort"],
            Setting::FilesReverse(_) => &["files-reverse"],
            Setting::Dates(_) => &["dates"],
            Setting::Units(_) => &["units"],
            Setting::SizeColors(_) => &["size-colors"],
            Setting::DiskBars(_) => &["disk-bars"],
            Setting::Sidebar(_) => &["sidebar"],
            Setting::SidebarWidth(_) => &["sidebar-width"],
            Setting::Preview(_) => &["preview"],
            Setting::History(_) => &["history"],
            Setting::StartView(_) => &["start-view"],
            Setting::Scroll(_) => &["scroll"],
            Setting::DoubleClick(_) => &["double-click"],
        }
    }

    /// True if config `c` has this setting.
    fn holds(self, c: &Config) -> bool {
        match self {
            Setting::Theme(t) => c.theme == t,
            Setting::Icons(i) => c.icons == i,
            Setting::Hidden(b) => c.show_hidden == Some(b),
            Setting::Sort(s) => c.sort == s,
            Setting::Mouse(on) => c.mouse == on,
            Setting::Look(l) => c.look == l,
            Setting::DirsFirst(on) => c.dirs_first == on,
            Setting::FilesSort(o) => c.files_sort == o,
            Setting::FilesReverse(on) => c.files_reverse == on,
            Setting::Dates(on) => c.prefs.relative_dates == on,
            Setting::Units(u) => c.prefs.units == u,
            Setting::SizeColors(on) => c.prefs.size_colors == on,
            Setting::DiskBars(on) => c.prefs.disk_bars == on,
            Setting::Sidebar(s) => c.sidebar == s,
            Setting::SidebarWidth(w) => c.prefs.sidebar_width == w,
            Setting::Preview(on) => c.preview == on,
            Setting::History(on) => c.history == on,
            Setting::StartView(v) => c.start_view == v,
            Setting::Scroll(n) => c.prefs.scroll == n,
            Setting::DoubleClick(ms) => c.prefs.double_click_ms == ms,
        }
    }
}

/// The key of a `key = value` line as [`parse`] reads it; `None` for
/// comments, empty lines and the `pin`, `terminal`, `opener` and `start`
/// lines.
fn setting_key(raw: &str) -> Option<String> {
    if raw_value(raw, "terminal").is_some()
        || raw_value(raw, "opener").is_some()
        || raw_value(raw, "start").is_some()
        || pin_value(raw).is_some()
    {
        return None;
    }
    let line = raw.split('#').next().unwrap_or("").trim();
    let (key, _) = line.split_once('=')?;
    Some(key.trim().to_lowercase().replace('_', "-"))
}

/// `text` with setting `s`: the last line for it (any of its keys, also a
/// line with a bad value) becomes `key = value`, keeping a `# comment` and
/// the line end; without such a line one is added at the end. Every other
/// byte stays as it was.
pub fn with_setting(text: &str, s: Setting) -> String {
    let new = format!("{} = {}", s.key(), s.value());
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let last = lines
        .iter()
        .rposition(|l| setting_key(l).is_some_and(|k| s.keys().contains(&k.as_str())));
    let mut out = String::with_capacity(text.len() + new.len() + 2);
    let Some(last) = last else {
        out.push_str(text);
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&new);
        out.push('\n');
        return out;
    };
    for (i, line) in lines.iter().enumerate() {
        if i != last {
            out.push_str(line);
            continue;
        }
        let body = line.trim_end_matches(['\n', '\r']);
        out.push_str(&new);
        if let Some(c) = body.find('#') {
            out.push(' ');
            out.push_str(&body[c..]);
        }
        out.push_str(&line[body.len()..]);
    }
    out
}

/// Write setting `s` into the config file `file` (the Settings screen):
/// the same checks, log first and atomic write as [`set_pin`]. The new
/// text is read back the way the program reads the file and must hold
/// `s`, else nothing is written.
pub fn set_setting(log: &Log, file: &Path, s: Setting) -> Result<Done, String> {
    let fail = |why: String| format!("Not saved: {why}.");
    let place = place(file).ok_or_else(|| fail("no place for the config file".to_owned()))?;
    let current = read_current(place.0, place.1, place.2).map_err(fail)?;
    let new_text = with_setting(&current.text, s);
    if !s.holds(&parse(&new_text).0) {
        return Err(fail("the config file cannot be changed safely".to_owned()));
    }
    let to = format!("{} = {}", s.key(), s.value());
    match save(
        log,
        Edit::Setting,
        file,
        Some(Path::new(&to)),
        place,
        &current,
        &new_text,
    ) {
        Ok(done) => Ok(done),
        Err(Unsaved::Before(why)) => Err(fail(why)),
        Err(Unsaved::After(why)) => Err(why),
    }
}

/// `text` with the `key.*` lines of `edit`: for each action changed, every
/// line for it goes and the last one becomes `key.<action> = <keys>`
/// (keeping a `# comment` and the line end), or one is added at the end;
/// back to the default removes its lines. `all`: every `key.` line goes.
/// Every other byte stays as it was.
pub fn with_keys(text: &str, edit: &crate::core::keys::KeyEdit) -> String {
    use crate::core::keys::{default_of, names};
    let name_of =
        |line: &str| setting_key(line).and_then(|k| k.strip_prefix("key.").map(str::to_owned));
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut out = String::with_capacity(text.len() + 64);
    let mut added = Vec::new();
    for (name, keys) in &edit.changes {
        let keys = keys.as_ref().filter(|k| {
            default_of(name).is_none_or(|d| **k != [crate::core::keys::Press::plain(d)])
        });
        added.push((
            name.as_str(),
            keys.map(|k| format!("key.{name} = {}", names(k))),
            false,
        ));
    }
    let last: Vec<Option<usize>> = added
        .iter()
        .map(|(name, _, _)| {
            lines
                .iter()
                .rposition(|l| name_of(l).as_deref() == Some(*name))
        })
        .collect();
    for (i, line) in lines.iter().enumerate() {
        let Some(name) = name_of(line) else {
            out.push_str(line);
            continue;
        };
        if edit.all {
            continue;
        }
        let Some(a) = added.iter().position(|x| x.0 == name) else {
            out.push_str(line);
            continue;
        };
        if last[a] != Some(i) {
            continue;
        }
        if let Some(new) = &added[a].1 {
            let body = line.trim_end_matches(['\n', '\r']);
            out.push_str(new);
            if let Some(c) = body.find('#') {
                out.push(' ');
                out.push_str(&body[c..]);
            }
            out.push_str(&line[body.len()..]);
        }
        added[a].2 = true;
    }
    for (_, new, placed) in &added {
        if let (Some(new), false) = (new, placed) {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(new);
            out.push('\n');
        }
    }
    out
}

/// Write the key change `edit` into the config file `file` (the Keys
/// screen): the same checks, log first and atomic write as
/// [`set_setting`]. The new text, read back the way the program reads the
/// file, must give exactly the keymap `want`, else nothing is written
/// (for example a refused `key.*` line in the file would come into use).
pub fn set_keys(
    log: &Log,
    file: &Path,
    edit: &crate::core::keys::KeyEdit,
    want: &crate::core::keys::Keymap,
) -> Result<Done, String> {
    let fail = |why: String| format!("Not saved: {why}.");
    let place = place(file).ok_or_else(|| fail("no place for the config file".to_owned()))?;
    let current = read_current(place.0, place.1, place.2).map_err(fail)?;
    let new_text = with_keys(&current.text, edit);
    if !parse(&new_text).0.keys.same(want) {
        return Err(fail(
            "the config file has key lines the program does not use (see the message at the \
             start); change them by hand first"
                .to_owned(),
        ));
    }
    let to = edit.summary();
    match save(
        log,
        Edit::Setting,
        file,
        Some(Path::new(&to)),
        place,
        &current,
        &new_text,
    ) {
        Ok(done) => Ok(done),
        Err(Unsaved::Before(why)) => Err(fail(why)),
        Err(Unsaved::After(why)) => Err(why),
    }
}

/// A setting typed as text, kept as written (case, `#`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Text {
    /// `terminal = <program>`.
    Terminal,
    /// `opener = <program>`.
    Opener,
    /// `start = <folder>`.
    Start,
}

impl Text {
    pub fn key(self) -> &'static str {
        match self {
            Text::Terminal => "terminal",
            Text::Opener => "opener",
            Text::Start => "start",
        }
    }

    /// The text can be this setting (the same check as reading it).
    pub fn check(self, value: &str) -> Result<(), String> {
        match self {
            Text::Terminal | Text::Opener => crate::files::terminal::program_text(value),
            Text::Start => pin_text(value),
        }
        .map_err(str::to_owned)
    }

    fn holds(self, c: &Config, value: Option<&str>) -> bool {
        match self {
            Text::Terminal => c.terminal.as_deref() == value,
            Text::Opener => c.opener.as_deref() == value,
            Text::Start => c.start.as_deref() == value,
        }
    }
}

/// `text` with the text setting `t`: the last line for it becomes
/// `key = value` (`None`: every line for it goes), or one is added at the
/// end. Every other byte stays as it was.
pub fn with_text(text: &str, t: Text, value: Option<&str>) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let last = lines.iter().rposition(|l| raw_value(l, t.key()).is_some());
    let mut out = String::with_capacity(text.len() + 64);
    for (i, line) in lines.iter().enumerate() {
        if raw_value(line, t.key()).is_none() {
            out.push_str(line);
        } else if let (true, Some(v)) = (Some(i) == last, value) {
            let body = line.trim_end_matches(['\n', '\r']);
            out.push_str(&format!("{} = {v}", t.key()));
            out.push_str(&line[body.len()..]);
        }
    }
    if let (None, Some(v)) = (last, value) {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!("{} = {v}\n", t.key()));
    }
    out
}

/// Write the text setting `t` (the Settings screen): the same checks, log
/// first and atomic write as [`set_setting`].
pub fn set_text(log: &Log, file: &Path, t: Text, value: Option<&str>) -> Result<Done, String> {
    let fail = |why: String| format!("Not saved: {why}.");
    if let Some(v) = value {
        t.check(v)
            .map_err(|why| fail(format!("the {} {why}", t.key())))?;
    }
    let place = place(file).ok_or_else(|| fail("no place for the config file".to_owned()))?;
    let current = read_current(place.0, place.1, place.2).map_err(fail)?;
    let new_text = with_text(&current.text, t, value);
    if !t.holds(&parse(&new_text).0, value) {
        return Err(fail("the config file cannot be changed safely".to_owned()));
    }
    let to = match value {
        Some(v) => format!("{} = {v}", t.key()),
        None => format!("{} removed", t.key()),
    };
    match save(
        log,
        Edit::Setting,
        file,
        Some(Path::new(&to)),
        place,
        &current,
        &new_text,
    ) {
        Ok(done) => Ok(done),
        Err(Unsaved::Before(why)) => Err(fail(why)),
        Err(Unsaved::After(why)) => Err(why),
    }
}

/// The config file as (folder of its folder, its folder, its name).
fn place(file: &Path) -> Option<(&Path, &OsStr, &OsStr)> {
    let (folder, name) = (file.parent()?, file.file_name()?);
    Some((folder.parent()?, folder.file_name()?, name))
}

enum Unsaved {
    /// Nothing was written.
    Before(String),
    /// Written, but the log could not record it.
    After(String),
}

/// Log first, then write `new_text` over `current` (a dry run only logs).
fn save(
    log: &Log,
    edit: Edit,
    path: &Path,
    to: Option<&Path>,
    (base, folder_name, name): (&Path, &OsStr, &OsStr),
    current: &Current,
    new_text: &str,
) -> Result<Done, Unsaved> {
    let broken = |e: std::io::Error| Unsaved::Before(format!("the action log does not work ({e})"));
    let planned = log.plan_edit(edit, path, to).map_err(broken)?;
    if log.dry_run() {
        planned.finish(Ok(())).map_err(broken)?;
        return Ok(Done::DryRun);
    }
    let result = write_config(base, folder_name, name, current, new_text);
    let logged = planned.finish(result.as_ref().map(|_| ()).map_err(String::as_str));
    result.map_err(Unsaved::Before)?;
    logged.map_err(|e| {
        Unsaved::After(format!(
            "Done, but the action log could not record the result ({e})."
        ))
    })?;
    Ok(Done::Done)
}

/// Link message: a dotfiles tool may own the config.
const LINKED: &str = "is a link (for example from a dotfiles tool); the program does not \
                      change it there, edit it by hand";

/// The config folder `folder_name` in `base`, if it is there: a real
/// folder (not a link) of this user.
fn config_folder(base: &OwnedFd, folder_name: &OsStr) -> Result<Option<OwnedFd>, String> {
    let st = match statx(base, folder_name, NOFOLLOW, STAT_MASK) {
        Ok(st) => st,
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(format!("the config folder: {e}")),
    };
    match FileType::from_raw_mode(st.stx_mode.into()) {
        FileType::Directory => {}
        FileType::Symlink => return Err(format!("the config folder {LINKED}")),
        _ => return Err("the config folder is not a folder".to_owned()),
    }
    if st.stx_uid != rustix::process::getuid().as_raw() {
        return Err("the config folder belongs to another user".to_owned());
    }
    let fd = fsops::open_same_dir(base, folder_name, &st)?;
    Ok(Some(fd))
}

/// Read the config file for a change (nothing is created). It must be a
/// regular file (not a link) of this user, at most 64 KiB of UTF-8. A
/// missing `cakefs/config` starts from the old name's file (same checks),
/// as a new file: the old one is only read.
fn read_current(base: &Path, folder_name: &OsStr, name: &OsStr) -> Result<Current, String> {
    let current = read_one(base, folder_name, name)?;
    if current.ident.is_some() || folder_name != FOLDER {
        return Ok(current);
    }
    let old = read_one(base, OsStr::new(OLD_FOLDER), name).map_err(|e| {
        format!("{e} (in the old folder {OLD_FOLDER}, which is read while {FOLDER} has no config)")
    })?;
    Ok(Current {
        text: old.text,
        ident: None,
        mode: 0o600,
    })
}

/// [`read_current`] for one folder.
fn read_one(base: &Path, folder_name: &OsStr, name: &OsStr) -> Result<Current, String> {
    let empty = Current {
        text: String::new(),
        ident: None,
        mode: 0o600,
    };
    let base = match openat(
        CWD,
        base,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(empty),
        Err(e) => return Err(format!("{}: {e}", base.display())),
    };
    let Some(folder) = config_folder(&base, folder_name)? else {
        return Ok(empty);
    };
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match openat(&folder, name, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(empty),
        Err(Errno::LOOP) => return Err(format!("the config file {LINKED}")),
        Err(e) => return Err(format!("the config file: {e}")),
    };
    let st = statx(&fd, "", AtFlags::EMPTY_PATH, STAT_MASK)
        .map_err(|e| format!("the config file: {e}"))?;
    if FileType::from_raw_mode(st.stx_mode.into()) != FileType::RegularFile {
        return Err("the config file is not a regular file".to_owned());
    }
    if st.stx_uid != rustix::process::getuid().as_raw() {
        return Err("the config file belongs to another user".to_owned());
    }
    let mut bytes = Vec::new();
    std::fs::File::from(fd)
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("the config file: {e}"))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!(
            "the config file is larger than {} KiB",
            MAX_BYTES / 1024
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| "the config file is not valid UTF-8 text".to_owned())?;
    Ok(Current {
        text,
        ident: Some((fsops::dev(&st), st.stx_ino)),
        mode: u32::from(st.stx_mode) & 0o777,
    })
}

/// Write `text` as the new config file: folders made (0700) if missing,
/// a new temporary file (0600, `O_EXCL`) in the same folder, `fsync`, then
/// renamed over the file read before (only if it is still that file; a
/// new file never replaces one that appeared meanwhile).
fn write_config(
    base: &Path,
    folder_name: &OsStr,
    name: &OsStr,
    current: &Current,
    text: &str,
) -> Result<(), String> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(base)
        .map_err(|e| format!("{}: {e}", base.display()))?;
    let base = openat(
        CWD,
        base,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("{}: {e}", base.display()))?;
    match mkdirat(&base, folder_name, Mode::from_raw_mode(0o700)) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(e) => return Err(format!("the config folder: {e}")),
    }
    let folder = config_folder(&base, folder_name)?
        .ok_or_else(|| "the config folder disappeared".to_owned())?;
    let tmp = format!(
        ".{}.tmp-{}-{}",
        name.to_string_lossy(),
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    );
    let flags = OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = openat(&folder, tmp.as_str(), flags, Mode::from_raw_mode(0o600))
        .map_err(|e| format!("cannot write a new config file: {e}"))?;
    let gone = |why: String| {
        let _ = unlinkat(&folder, tmp.as_str(), AtFlags::empty());
        why
    };
    // The old rights, but never writable for others.
    let mode = (current.mode & 0o644) | 0o600;
    fchmod(&fd, Mode::from_raw_mode(mode)).map_err(|e| gone(e.to_string()))?;
    let mut f = std::fs::File::from(fd);
    f.write_all(text.as_bytes())
        .and_then(|()| f.sync_all())
        .map_err(|e| gone(format!("cannot write a new config file: {e}")))?;
    drop(f);
    let now = match statx(&folder, name, NOFOLLOW, STAT_MASK) {
        Ok(st) => Some((fsops::dev(&st), st.stx_ino)),
        Err(Errno::NOENT) => None,
        Err(e) => return Err(gone(format!("the config file: {e}"))),
    };
    if now != current.ident {
        return Err(gone(
            "the config file changed meanwhile; nothing was written".to_owned(),
        ));
    }
    let renamed = match current.ident {
        Some(_) => renameat(&folder, tmp.as_str(), &folder, name),
        None => renameat_with(&folder, tmp.as_str(), &folder, name, RenameFlags::NOREPLACE),
    };
    renamed.map_err(|e| match e {
        Errno::EXIST => gone("a config file appeared meanwhile; nothing was written".to_owned()),
        e => gone(format!("cannot replace the config file: {e}")),
    })?;
    fsync(&folder).map_err(|e| format!("the config folder: {e}"))
}

fn clip(s: &str) -> String {
    s.chars().take(30).collect()
}

fn sort(v: &str) -> Option<SortKey> {
    Some(match v {
        "size" | "grootte" => SortKey::Size,
        "name" | "naam" => SortKey::Name,
        "date" | "datum" => SortKey::Date,
        "items" | "aantal" => SortKey::Items,
        _ => return None,
    })
}

fn order(v: &str) -> Option<Order> {
    match v {
        "name" => Some(Order::Name),
        "size" => Some(Order::Size),
        "date" => Some(Order::Date),
        _ => None,
    }
}

fn boolean(v: &str) -> Option<bool> {
    match v {
        "yes" | "true" | "on" | "1" | "ja" | "aan" => Some(true),
        "no" | "false" | "off" | "0" | "nee" | "uit" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    #[test]
    fn the_opener_keeps_its_case_and_is_one_program() {
        let (c, problems) = parse("opener = /Opt/My-Open/run\nopener = mpv --fs\n");
        assert_eq!(c.opener.as_deref(), Some("/Opt/My-Open/run"));
        assert_eq!(
            problems,
            ["line 2: the opener must be one program, without arguments or spaces"]
        );
        assert_eq!(
            with_text("opener = a\ntheme = mono\n", Text::Opener, Some("Handlr")),
            "opener = Handlr\ntheme = mono\n"
        );
        assert_eq!(with_text("opener = a\n", Text::Opener, None), "");
        assert!(Text::Opener.check("x y").is_err() && Text::Opener.check("xdg-open").is_ok());
        // Never read as another setting.
        assert_eq!(parse("opener = sort=size\n").1, Vec::<String>::new());
    }

    #[test]
    fn the_terminal_keeps_its_case_and_is_one_program() {
        let (c, problems) = parse("TERMINAL = /Opt/My-Term/Run # not a comment\n");
        assert_eq!(
            c.terminal, None,
            "a # is not a comment there: refused, not cut"
        );
        assert_eq!(
            problems,
            ["line 1: the terminal must be one program, without arguments or spaces"]
        );
        let (c, problems) = parse("terminal = /Opt/My-Term/Run\n");
        assert_eq!(
            (c.terminal.as_deref(), problems.len()),
            (Some("/Opt/My-Term/Run"), 0)
        );
        let (c, problems) =
            parse("terminal = Kitty\nterminal = kitty -e sh\nterminal = bin/foot\n");
        assert_eq!(c.terminal.as_deref(), Some("Kitty"));
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn full_file() {
        let (c, p) = parse(
            "# my settings\n\
             sort = name\n\
             hidden = no   # do not show\n\
             apparent-size = yes\n\
             one-file-system = on\n\
             theme = \"light\"\n\
             icons = Nerd\n\
             dirs_first = yes\n\
             Muis = uit\n\
             look = boxed\n",
        );
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(
            c,
            Config {
                sort: SortKey::Name,
                show_hidden: Some(false),
                apparent_size: true,
                one_file_system: true,
                theme: Theme::Light,
                dirs_first: true,
                pins: Vec::new(),
                icons: Icons::Nerd,
                terminal: None,
                opener: None,
                mouse: false,
                look: Look::Boxed,
                ..Config::default()
            }
        );
    }

    #[test]
    fn dutch_aliases_and_case() {
        let (c, p) = parse("Sorteren = Datum\nTHEMA=mono\nschijnbare_grootte=ja\neen-schijf=1\n");
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(c.sort, SortKey::Date);
        assert_eq!(c.theme, Theme::Mono);
        assert!(c.apparent_size && c.one_file_system);
    }

    #[test]
    fn empty_and_broken_lines() {
        assert_eq!(parse(""), (Config::default(), vec![]));
        assert_eq!(parse("\n  \n# x\n").0, Config::default());
        let (c, p) = parse("colour = red\nsort = big\njust text\ntheme = mono\n");
        assert_eq!(c.theme, Theme::Mono, "valid lines still count");
        assert_eq!(c.sort, SortKey::Size);
        assert_eq!(p.len(), 3);
        assert!(p[0].starts_with("line 1: unknown key 'colour'"));
        assert!(p[1].starts_with("line 2: invalid value 'big'"));
        assert!(p[2].starts_with("line 3:"));
    }

    #[test]
    fn pins_keep_their_text_and_bad_ones_are_reported() {
        let (c, p) = parse(
            "pin = /mnt/Data # not a comment here\n\
             PIN=/Home/Me/My Games\n\
             pin = /mnt/Data # not a comment here\n\
             pin = relative/dir\n\
             pin = /a\tb\n\
             pin = /a/../etc\n\
             # pin = /commented\n\
             sort = name # a comment\n",
        );
        assert_eq!(
            c.pins,
            [
                PathBuf::from("/mnt/Data # not a comment here"),
                PathBuf::from("/Home/Me/My Games")
            ]
        );
        assert_eq!(c.sort, SortKey::Name);
        assert_eq!(p.len(), 3, "{p:?}");
        assert!(p[0].contains("line 4") && p[0].contains("absolute"));
        assert!(p[1].contains("control character"));
        assert!(p[2].contains(".."));
        let many: String = (0..MAX_PINS + 1)
            .map(|i| format!("pin = /p{i}\n"))
            .collect();
        let (c, p) = parse(&many);
        assert_eq!((c.pins.len(), p.len()), (MAX_PINS, 1));
        for bad in ["", "x", "/a\nb", "/a\rb", "/a\u{1b}b", " /a", "/a ", "/./a"] {
            assert!(pin_text(bad).is_err(), "{bad:?}");
        }
        assert!(pin_text(&format!("/{}", "a".repeat(4096))).is_err());
        assert!(pin_text("/mnt/my data/#1").is_ok());
    }

    #[test]
    fn with_pin_keeps_every_other_byte() {
        let text = "# settings\r\ntheme = mono\r\npin = /a\npin=/a\r\npin = /b\nsort = name";
        assert_eq!(
            with_pin(text, "/c", true),
            "# settings\r\ntheme = mono\r\npin = /a\npin=/a\r\npin = /b\nsort = name\npin = /c\n"
        );
        // Doubles of the same path become one line, at the end.
        assert_eq!(
            with_pin(text, "/a", true),
            "# settings\r\ntheme = mono\r\npin = /b\nsort = name\npin = /a\n"
        );
        assert_eq!(
            with_pin(text, "/a", false),
            "# settings\r\ntheme = mono\r\npin = /b\nsort = name"
        );
        assert_eq!(with_pin("", "/a", true), "pin = /a\n");
    }

    fn pin_log(t: &TestDir, dry_run: bool) -> Log {
        Log::open(&t.path("state/log"), dry_run).unwrap()
    }

    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn set_pin_creates_the_file_only_then_and_keeps_the_rest() {
        let t = TestDir::new();
        std::fs::create_dir_all(t.path("disks/My Data")).unwrap();
        std::fs::create_dir_all(t.path("disks/Games")).unwrap();
        let file = t.path("cfg/cakefs/config");
        // Dry run: logged, nothing created.
        let (done, pins) =
            set_pin(&pin_log(&t, true), &file, &t.path("disks/My Data"), true).unwrap();
        assert_eq!((done, pins.len()), (Done::DryRun, 0));
        assert!(!t.path("cfg").exists());
        // A new file: 0600 in a 0700 folder, one line.
        let data = t.path("disks/My Data");
        let (done, pins) = set_pin(&pin_log(&t, false), &file, &data, true).unwrap();
        assert_eq!((done, pins.clone()), (Done::Done, vec![data.clone()]));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("pin = {}\n", data.display())
        );
        assert_eq!((mode(&file), mode(&t.path("cfg/cakefs"))), (0o600, 0o700));
        // An existing file: comments, CRLF, other keys and the missing last
        // newline stay; its rights too (never writable for others).
        let old = "# mine\r\ntheme = mono\r\npin = /elsewhere # x\nsort = name";
        std::fs::write(&file, old).unwrap();
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o666))
            .unwrap();
        let games = t.path("disks/Games");
        let (_, pins) = set_pin(&pin_log(&t, false), &file, &games, true).unwrap();
        let after = std::fs::read_to_string(&file).unwrap();
        assert_eq!(after, format!("{old}\npin = {}\n", games.display()));
        assert_eq!(pins, [PathBuf::from("/elsewhere # x"), games.clone()]);
        assert_eq!(mode(&file), 0o644);
        // Through a link to the folder: the real path is pinned, once.
        std::os::unix::fs::symlink(&games, t.path("to-games")).unwrap();
        set_pin(&pin_log(&t, false), &file, &t.path("to-games"), true).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), after);
        // Unpin: exactly that line goes; a gone pin can be unpinned too.
        let (_, pins) = set_pin(
            &pin_log(&t, false),
            &file,
            Path::new("/elsewhere # x"),
            false,
        )
        .unwrap();
        assert_eq!(pins, std::slice::from_ref(&games));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!(
                "# mine\r\ntheme = mono\r\nsort = name\npin = {}\n",
                games.display()
            )
        );
        let names: Vec<_> = std::fs::read_dir(t.path("cfg/cakefs"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["config"], "no temporary file left");
        let log = std::fs::read_to_string(t.path("state/log")).unwrap();
        assert_eq!(log.matches("DRY-RUN PIN PLAN").count(), 1, "{log}");
        assert_eq!(log.matches(" PIN OK").count(), 4, "{log}");
        assert_eq!(log.matches(" UNPIN OK").count(), 1, "{log}");
    }

    #[test]
    fn set_pin_refuses_before_the_log() {
        let t = TestDir::new();
        std::fs::create_dir_all(t.path("d")).unwrap();
        std::fs::create_dir_all(t.path("a\nb")).unwrap();
        t.write("plain.txt", b"x");
        let file = t.path("cfg/cakefs/config");
        let refused = |file: &Path, dir: &Path, on: bool| {
            set_pin(&pin_log(&t, false), file, dir, on).unwrap_err()
        };
        assert!(refused(&file, &t.path("a\nb"), true).contains("control character"));
        assert!(refused(&file, &t.path("plain.txt"), true).contains("not a folder"));
        assert!(refused(&file, &t.path("none"), true).starts_with("Not pinned"));
        assert!(refused(&file, &t.path("d"), false).contains("not pinned"));
        // The config file or its folder is a link (a dotfiles tool).
        t.write("dotfiles/config", b"theme = mono\n");
        std::fs::create_dir_all(t.path("cfg/cakefs")).unwrap();
        std::os::unix::fs::symlink(t.path("dotfiles/config"), &file).unwrap();
        assert!(refused(&file, &t.path("d"), true).contains("is a link"));
        assert_eq!(
            std::fs::read(t.path("dotfiles/config")).unwrap(),
            b"theme = mono\n"
        );
        std::os::unix::fs::symlink(t.path("dotfiles"), t.path("cfg2")).unwrap();
        std::fs::create_dir_all(t.path("base")).unwrap();
        std::os::unix::fs::symlink(t.path("dotfiles"), t.path("base/cakefs")).unwrap();
        let linked_folder = t.path("base/cakefs/config");
        assert!(refused(&linked_folder, &t.path("d"), true).contains("config folder is a link"));
        // A FIFO in its place: refused without blocking.
        std::fs::remove_file(&file).unwrap();
        rustix::fs::mknodat(CWD, &file, FileType::Fifo, Mode::from_raw_mode(0o600), 0).unwrap();
        assert!(refused(&file, &t.path("d"), true).contains("not a regular file"));
        std::fs::remove_file(&file).unwrap();
        // Full: no 257th pin.
        let many: String = (0..MAX_PINS).map(|i| format!("pin = /p{i}\n")).collect();
        std::fs::write(&file, &many).unwrap();
        assert!(refused(&file, &t.path("d"), true).contains("256"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), many);
        assert!(
            !t.path("state/log").exists() || std::fs::read(t.path("state/log")).unwrap().is_empty()
        );
    }

    #[test]
    fn with_setting_changes_one_line_and_keeps_every_other_byte() {
        let orange = Setting::Theme(Theme::Orange);
        // Replaced: the last line for it, also under its Dutch key; the
        // comment and the CRLF stay.
        let text = "thema = licht\r\n# theme = mono\r\nTheme = mono  # mine\r\nsort = name";
        assert_eq!(
            with_setting(text, orange),
            "thema = licht\r\n# theme = mono\r\ntheme = orange # mine\r\nsort = name"
        );
        assert_eq!(with_setting("thema = licht\n", orange), "theme = orange\n");
        // A broken line for it is replaced too; other keys never.
        assert_eq!(
            with_setting("hidden = maybe\nicons = nerd\n", Setting::Hidden(true)),
            "hidden = yes\nicons = nerd\n"
        );
        // Not there: added at the end (a missing last newline first).
        assert_eq!(
            with_setting("sort = name", Setting::Icons(Icons::Ascii)),
            "sort = name\nicons = ascii\n"
        );
        assert_eq!(
            with_setting("", Setting::Sort(SortKey::Items)),
            "sort = items\n"
        );
        // Pin and terminal lines are never taken for a setting.
        let text = "pin = /data/theme = x\nterminal = /opt/sort=1\n";
        assert_eq!(
            with_setting(text, Setting::Sort(SortKey::Date)),
            format!("{text}sort = date\n")
        );
        // Every value reads back as itself.
        let all = [
            Theme::Standard,
            Theme::Light,
            Theme::Mono,
            Theme::Orange,
            Theme::Nord,
            Theme::Gruvbox,
            Theme::CatppuccinMocha,
            Theme::TokyoNight,
            Theme::System,
        ]
        .map(Setting::Theme)
        .into_iter()
        .chain([Icons::Unicode, Icons::Nerd, Icons::Ascii].map(Setting::Icons))
        .chain([true, false].map(Setting::Hidden))
        .chain([SortKey::Size, SortKey::Name, SortKey::Date, SortKey::Items].map(Setting::Sort))
        .chain([true, false].map(Setting::Mouse))
        .chain([Look::Flat, Look::Boxed].map(Setting::Look));
        for s in all {
            let (c, problems) = parse(&with_setting("", s));
            assert!(s.holds(&c) && problems.is_empty(), "{s:?}");
        }
    }

    #[test]
    fn key_lines_are_replaced_removed_or_added_and_nothing_else_changes() {
        use crate::core::keys::{KeyEdit, Press};
        let edit = |changes: Vec<(&str, Option<&str>)>| KeyEdit {
            changes: changes
                .into_iter()
                .map(|(n, k)| (n.to_owned(), k.map(|k| vec![Press::parse(k).unwrap()])))
                .collect(),
            all: false,
        };
        let old = "# keys\r\nkey.trash = z # mine\r\nKEY.Mark_All = C-a\ntheme = mono\nkey.trash = q\nkey.nope = 1";
        assert_eq!(
            with_keys(
                old,
                &edit(vec![("trash", Some("x")), ("undo", Some("C-z"))])
            ),
            "# keys\r\nKEY.Mark_All = C-a\ntheme = mono\nkey.trash = x\nkey.nope = 1\nkey.undo = C-z\n"
        );
        // The default key (or None) removes every line of that action.
        assert_eq!(
            with_keys(old, &edit(vec![("trash", Some("d")), ("mark-all", None)])),
            "# keys\r\ntheme = mono\nkey.nope = 1"
        );
        let all = KeyEdit {
            changes: Vec::new(),
            all: true,
        };
        assert_eq!(with_keys(old, &all), "# keys\r\ntheme = mono\n");
        assert_eq!(
            with_keys("", &edit(vec![("trash", Some("Space"))])),
            "key.trash = Space\n"
        );
        // Saved: logged first, read back as the keymap asked for.
        let t = TestDir::new();
        let file = t.path("cfg/cakefs/config");
        t.write("cfg/cakefs/config", b"theme = mono\n");
        let e = edit(vec![("trash", Some("z"))]);
        let want = crate::core::keys::Keymap::default()
            .with_changes(&e.changes)
            .unwrap();
        assert_eq!(
            set_keys(&pin_log(&t, true), &file, &e, &want),
            Ok(Done::DryRun)
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "theme = mono\n");
        assert_eq!(
            set_keys(&pin_log(&t, false), &file, &e, &want),
            Ok(Done::Done)
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "theme = mono\nkey.trash = z\n"
        );
        let log = std::fs::read_to_string(t.path("state/log")).unwrap();
        assert!(log.contains("key.trash = z"), "{log}");
        // A refused line in the file would come into use: nothing written.
        let text = "key.trash = z\nkey.undo = z\n";
        t.write("cfg/cakefs/config", text.as_bytes());
        let (now, problems) = parse(text);
        assert_eq!(problems.len(), 1);
        let e = edit(vec![("trash", Some("w"))]);
        let want = now.keys.with_changes(&e.changes).unwrap();
        let err = set_keys(&pin_log(&t, false), &file, &e, &want).unwrap_err();
        assert!(err.contains("by hand"), "{err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }

    #[test]
    fn the_new_settings_are_read_and_written_back_and_bounds_hold() {
        let (c, p) = parse(
            "files-sort = size\nfiles-reverse = yes\ndates = fixed\nunits = decimal\n\
             size-colors = off\ndisk-bars = no\nsidebar = off\nsidebar-width = 24\n\
             preview = on\nstart-view = storage\nscroll = 5\ndouble-click = 300ms\n\
             start = /data/My #1\n",
        );
        assert!(p.is_empty(), "{p:?}");
        assert_eq!((c.files_sort, c.files_reverse), (Order::Size, true));
        let want = Prefs {
            units: Units::Decimal,
            relative_dates: false,
            size_colors: false,
            disk_bars: false,
            scroll: 5,
            double_click_ms: 300,
            sidebar_width: 24,
        };
        assert_eq!(c.prefs, want);
        assert!(c.sidebar == SidebarMode::Off && c.preview && c.start_view == StartView::Storage);
        assert_eq!(parse("").0.sidebar, SidebarMode::Auto, "the default");
        assert_eq!(parse("sidebar = yes\n").0.sidebar, SidebarMode::On);
        assert_eq!(parse("sidebar = auto\n").0.sidebar, SidebarMode::Auto);
        assert!(parse("").0.history, "history: on by default");
        assert!(!parse("history = off\n").0.history);
        assert_eq!(c.start.as_deref(), Some("/data/My #1"));
        // Out of bounds or wrong: reported, the default stays.
        let (c, p) = parse(
            "scroll = 0\nscroll = 11\ndouble-click = 100\nsidebar-width = 15\n\
             sidebar-width = 41\nunits = metric\ndates = soon\nstart = data\n",
        );
        assert_eq!(p.len(), 8, "{p:?}");
        assert_eq!(c.prefs, Prefs::default());
        assert_eq!(c.start, None);
        // Every step is written so that it reads back as itself.
        let all = [
            Setting::DirsFirst(true),
            Setting::FilesSort(Order::Date),
            Setting::FilesReverse(true),
            Setting::Dates(false),
            Setting::Units(Units::Decimal),
            Setting::SizeColors(false),
            Setting::DiskBars(false),
            Setting::Sidebar(SidebarMode::Auto),
            Setting::Sidebar(SidebarMode::On),
            Setting::Sidebar(SidebarMode::Off),
            Setting::SidebarWidth(0),
            Setting::SidebarWidth(40),
            Setting::Preview(true),
            Setting::History(false),
            Setting::StartView(StartView::Storage),
            Setting::Scroll(10),
            Setting::DoubleClick(800),
        ];
        for s in all {
            let (c, problems) = parse(&with_setting("theme = mono\n", s));
            assert!(s.holds(&c) && problems.is_empty(), "{s:?}");
        }
        assert_eq!(
            with_setting("dirs-first = no # mine\n", Setting::DirsFirst(true)),
            "dirs-first = on # mine\n"
        );
    }

    #[test]
    fn text_settings_keep_their_case_and_every_other_byte() {
        let old = "# x\r\nstart = /a\r\nterminal = kitty\nstart = /b\n";
        assert_eq!(
            with_text(old, Text::Start, Some("/Data/My #2")),
            "# x\r\nterminal = kitty\nstart = /Data/My #2\n"
        );
        assert_eq!(
            with_text(old, Text::Start, None),
            "# x\r\nterminal = kitty\n"
        );
        assert_eq!(
            with_text("theme = mono", Text::Terminal, Some("/opt/Foot")),
            "theme = mono\nterminal = /opt/Foot\n"
        );
        let t = TestDir::new();
        let file = t.path("cfg/cakefs/config");
        t.write("cfg/cakefs/config", old.as_bytes());
        let err =
            set_text(&pin_log(&t, false), &file, Text::Terminal, Some("kitty -e")).unwrap_err();
        assert!(err.contains("without arguments"), "{err}");
        assert_eq!(
            set_text(&pin_log(&t, true), &file, Text::Start, Some("/x")),
            Ok(Done::DryRun)
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), old);
        assert_eq!(
            set_text(&pin_log(&t, false), &file, Text::Terminal, None),
            Ok(Done::Done)
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# x\r\nstart = /a\r\nstart = /b\n"
        );
        let log = std::fs::read_to_string(t.path("state/log")).unwrap();
        assert!(log.contains("terminal removed"), "{log}");
    }

    #[test]
    fn set_setting_writes_only_its_line_and_the_file_reads_back() {
        let t = TestDir::new();
        let file = t.path("cfg/cakefs/config");
        // Dry run: logged, nothing created.
        let done = set_setting(&pin_log(&t, true), &file, Setting::Hidden(true)).unwrap();
        assert_eq!(done, Done::DryRun);
        assert!(!t.path("cfg").exists());
        // A full file: comments, pins, a terminal, CRLF, a Dutch key.
        let old = "# my settings\r\nverborgen = nee # for now\r\npin = /data/My Pics\n\
                   terminal = /Opt/Term\nsorteren = naam\ntheme = mono";
        t.write("cfg/cakefs/config", old.as_bytes());
        let mut want = old.to_owned();
        let steps = [
            (
                Setting::Hidden(true),
                "verborgen = nee # for now",
                "hidden = yes # for now",
            ),
            (
                Setting::Sort(SortKey::Date),
                "sorteren = naam",
                "sort = date",
            ),
            (
                Setting::Hidden(false),
                "hidden = yes # for now",
                "hidden = no # for now",
            ),
            (
                Setting::Theme(Theme::Orange),
                "theme = mono",
                "theme = orange",
            ),
        ];
        for (s, from, to) in steps {
            assert_eq!(set_setting(&pin_log(&t, false), &file, s), Ok(Done::Done));
            want = want.replacen(from, to, 1);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), want, "{s:?}");
            let (c, problems) = load_from(&file);
            assert!(s.holds(&c) && problems.is_none(), "{s:?}: {problems:?}");
            assert_eq!(c.pins, [PathBuf::from("/data/My Pics")]);
            assert_eq!(c.terminal.as_deref(), Some("/Opt/Term"));
        }
        // A new key goes at the end.
        set_setting(&pin_log(&t, false), &file, Setting::Icons(Icons::Nerd)).unwrap();
        want.push_str("\nicons = nerd\n");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), want);
        assert_eq!(mode(&file), 0o644, "the old rights stay");
        let names: Vec<_> = std::fs::read_dir(t.path("cfg/cakefs"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["config"], "no temporary file left");
        let log = std::fs::read_to_string(t.path("state/log")).unwrap();
        assert_eq!(log.matches("DRY-RUN SETTING PLAN").count(), 1, "{log}");
        assert_eq!(log.matches(" SETTING OK").count(), 6, "{log}");
        assert!(
            log.contains(" SETTING PLAN size=0 to=\"sort = date\" path="),
            "{log}"
        );
        // The log does not work: nothing written.
        let full = Log::open(Path::new("/dev/full"), false).unwrap();
        let err = set_setting(&full, &file, Setting::Hidden(true)).unwrap_err();
        assert!(err.starts_with("Not saved: the action log"), "{err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), want);
        // A linked config file (a dotfiles tool): refused, untouched.
        t.write("dotfiles/config", b"theme = mono\n");
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(t.path("dotfiles/config"), &file).unwrap();
        let err = set_setting(&pin_log(&t, false), &file, Setting::Hidden(true)).unwrap_err();
        assert!(
            err.contains("is a link") && err.contains("by hand"),
            "{err}"
        );
        assert_eq!(
            std::fs::read(t.path("dotfiles/config")).unwrap(),
            b"theme = mono\n"
        );
        assert!(
            set_setting(
                &pin_log(&t, false),
                Path::new("/config"),
                Setting::Hidden(true)
            )
            .unwrap_err()
            .contains("no place")
        );
    }

    #[test]
    fn write_config_never_replaces_a_file_changed_meanwhile() {
        let t = TestDir::new();
        let (base, folder, name) = (t.path("cfg"), OsStr::new("sm"), OsStr::new("config"));
        let file = t.path("cfg/sm/config");
        t.write("cfg/sm/config", b"theme = mono\n");
        let current = read_current(&base, folder, name).unwrap();
        // Swapped for another file (new inode) after it was read.
        std::fs::remove_file(&file).unwrap();
        t.write("cfg/sm/config", b"theme = light\n");
        let err = write_config(&base, folder, name, &current, "pin = /x\n").unwrap_err();
        assert!(err.contains("changed meanwhile"), "{err}");
        assert_eq!(std::fs::read(&file).unwrap(), b"theme = light\n");
        // Read as missing, then it appeared: never replaced.
        let t2 = TestDir::new();
        let base2 = t2.path("cfg");
        let missing = read_current(&base2, folder, name).unwrap();
        t2.write("cfg/sm/config", b"mine\n");
        let err = write_config(&base2, folder, name, &missing, "pin = /x\n").unwrap_err();
        assert!(err.contains("meanwhile"), "{err}");
        assert_eq!(std::fs::read(t2.path("cfg/sm/config")).unwrap(), b"mine\n");
        for dir in [t.path("cfg/sm"), t2.path("cfg/sm")] {
            assert_eq!(
                std::fs::read_dir(dir).unwrap().count(),
                1,
                "no temporary file left"
            );
        }
    }

    #[test]
    fn key_lines_keep_their_case_and_bad_ones_are_reported() {
        use crate::core::keys::Group;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let (c, p) =
            parse("key.trash = X\nKEY.Mark_All = C-a  # all\nkey.nope = z\nkey.undo = i\n");
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p[0].starts_with("line 3: unknown action"), "{p:?}");
        assert!(
            p[1].starts_with("line 4: key.undo = i: i is already"),
            "{p:?}"
        );
        let k = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(c.keys.translate(Group::Files, k('X')), Some(k('d')));
        assert_eq!(c.keys.translate(Group::Files, k('x')), Some(k('x')));
        let ca = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
        assert_eq!(c.keys.translate(Group::Files, ca), Some(k('a')));
        assert_eq!(c.keys.translate(Group::Files, k('a')), None);
        assert_eq!(
            c.keys.translate(Group::Files, k('u')),
            Some(k('u')),
            "undo kept u"
        );
    }

    #[test]
    fn the_old_config_is_read_until_the_new_one_exists_and_never_written() {
        let t = TestDir::new();
        let file = t.path("cfg/cakefs/config");
        let old_file = t.path("cfg/storage-manager/config");
        let old = "# from Storage Manager\ntheme = mono\npin = /data/Pics\n";
        t.write("cfg/storage-manager/config", old.as_bytes());
        let (c, problems) = load_all(&file);
        assert_eq!((c.theme, problems.len()), (Theme::Mono, 0));
        assert_eq!(c.pins, [PathBuf::from("/data/Pics")]);
        // A dry run changes nothing anywhere.
        set_setting(&pin_log(&t, true), &file, Setting::Hidden(true)).unwrap();
        assert!(!t.path("cfg/cakefs").exists());
        // The first change starts the new file (0600) from the old text.
        assert_eq!(
            set_setting(&pin_log(&t, false), &file, Setting::Hidden(true)),
            Ok(Done::Done)
        );
        let new = std::fs::read_to_string(&file).unwrap();
        assert_eq!(new, format!("{old}hidden = yes\n"));
        assert_eq!(mode(&file), 0o600);
        assert_eq!(
            std::fs::read_to_string(&old_file).unwrap(),
            old,
            "old file untouched"
        );
        // From now on only the new file counts.
        t.write("cfg/storage-manager/config", b"theme = light\n");
        let (c, _) = load_all(&file);
        assert_eq!((c.theme, c.show_hidden), (Theme::Mono, Some(true)));
        // A broken old file is reported, never repaired; a link is refused
        // for a change (read only through the link at the start).
        let t2 = TestDir::new();
        t2.write("cfg/storage-manager/config", b"theme = purple\n");
        let (c, problems) = load_all(&t2.path("cfg/cakefs/config"));
        assert_eq!(
            (c.theme, problems.len()),
            (Theme::Standard, 1),
            "{problems:?}"
        );
        let t3 = TestDir::new();
        t3.write("dotfiles/config", b"theme = mono\n");
        std::fs::create_dir_all(t3.path("cfg/storage-manager")).unwrap();
        std::os::unix::fs::symlink(
            t3.path("dotfiles/config"),
            t3.path("cfg/storage-manager/config"),
        )
        .unwrap();
        assert_eq!(load_all(&t3.path("cfg/cakefs/config")).0.theme, Theme::Mono);
        let err = set_setting(
            &pin_log(&t3, false),
            &t3.path("cfg/cakefs/config"),
            Setting::Hidden(true),
        )
        .unwrap_err();
        assert!(err.contains("old folder storage-manager"), "{err}");
        assert!(!t3.path("cfg/cakefs/config").exists());
        // Only a `cakefs` folder falls back, and only one step.
        assert_eq!(old_path(Path::new("/x/sm/config")), None);
        assert_eq!(old_path(&old_file), None);
    }

    #[test]
    fn paths() {
        let p =
            |x: Option<&str>, h: Option<&str>| default_path(x.map(Into::into), h.map(Into::into));
        assert_eq!(
            p(None, Some("/home/me")),
            Some(PathBuf::from("/home/me/.config/cakefs/config"))
        );
        assert_eq!(
            p(Some("/x"), Some("/home/me")),
            Some(PathBuf::from("/x/cakefs/config"))
        );
        assert_eq!(
            p(Some("rel"), Some("/home/me")),
            Some(PathBuf::from("/home/me/.config/cakefs/config"))
        );
        assert_eq!(p(None, None), None);
    }

    #[test]
    fn files() {
        let t = TestDir::new();
        // Missing: defaults, no message, nothing created.
        let missing = t.path("none/config");
        assert_eq!(load_from(&missing), (Config::default(), None));
        assert!(!t.path("none").exists());
        // Good file.
        t.write("ok", b"theme = mono\n");
        assert_eq!(load_from(&t.path("ok")).0.theme, Theme::Mono);
        // One message for several problems.
        t.write("bad", b"a = 1\nb = 2\ntheme = mono\n");
        let (c, msg) = load_from(&t.path("bad"));
        assert_eq!(c.theme, Theme::Mono);
        let msg = msg.unwrap();
        assert!(
            msg.contains("line 1") && msg.contains("and 1 more"),
            "{msg}"
        );
        // Too big, not UTF-8, a directory: all defaults with a message.
        t.write("big", &vec![b'#'; 70 * 1024]);
        t.write("bin", b"theme = \xff\n");
        std::fs::create_dir(t.path("dir")).unwrap();
        for name in ["big", "bin", "dir"] {
            let (c, msg) = load_from(&t.path(name));
            assert_eq!(c, Config::default(), "{name}");
            assert!(msg.unwrap().contains("ignored"), "{name}");
        }
    }
}
