//! The Settings screen (`,` in Files): the settings of the config file
//! that can be changed here, one row each. `Enter` (or `→`) takes the next
//! value, `←` the previous one; the app writes it to the config file
//! ([`crate::core::config::set_setting`]) and uses it at once. The
//! terminal and the start folder are typed in a field (`Enter` saves,
//! `Esc` cancels); the keys have their own screen.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::core::config::{Setting, Text};
use crate::core::prefs::{self, Prefs, SidebarMode, StartView, Units};
use crate::core::theme::{Icons, Look, Theme};
use crate::files::tree::Order;
use crate::storage::browser::SortKey;

/// The values of the settings shown (as in the config file, before
/// `NO_COLOR` or the locale change what is used).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Values {
    pub mouse: bool,
    pub theme: Theme,
    pub icons: Icons,
    pub look: Look,
    /// `None`: not set (Files hides hidden entries, Storage shows them).
    pub hidden: Option<bool>,
    pub sort: SortKey,
    pub files_sort: Order,
    pub files_reverse: bool,
    pub dirs_first: bool,
    pub sidebar: SidebarMode,
    pub preview: bool,
    pub history: bool,
    pub start_view: StartView,
    /// The start folder of Files (`None`: the home folder).
    pub start: Option<String>,
    /// The program that opens files (`None`: `xdg-open`).
    pub opener: Option<String>,
    pub prefs: Prefs,
}

impl Default for Values {
    fn default() -> Values {
        Values {
            mouse: true,
            theme: Theme::default(),
            icons: Icons::default(),
            look: Look::default(),
            hidden: None,
            sort: SortKey::default(),
            files_sort: Order::default(),
            files_reverse: false,
            dirs_first: false,
            sidebar: SidebarMode::Auto,
            preview: false,
            history: true,
            start_view: StartView::default(),
            start: None,
            opener: None,
            prefs: Prefs::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Mouse,
    Theme,
    Icons,
    Look,
    Hidden,
    Sort,
    FilesSort,
    FilesReverse,
    DirsFirst,
    Dates,
    Units,
    SizeColors,
    DiskBars,
    Sidebar,
    SidebarWidth,
    Preview,
    History,
    StartView,
    Start,
    Scroll,
    DoubleClick,
    Terminal,
    Opener,
    Problems,
    Keys,
}

pub const ROWS: [Row; 25] = [
    Row::Mouse,
    Row::Theme,
    Row::Icons,
    Row::Look,
    Row::Hidden,
    Row::Sort,
    Row::FilesSort,
    Row::FilesReverse,
    Row::DirsFirst,
    Row::Dates,
    Row::Units,
    Row::SizeColors,
    Row::DiskBars,
    Row::Sidebar,
    Row::SidebarWidth,
    Row::Preview,
    Row::History,
    Row::StartView,
    Row::Start,
    Row::Scroll,
    Row::DoubleClick,
    Row::Terminal,
    Row::Opener,
    Row::Problems,
    Row::Keys,
];

const THEMES: [Theme; 9] = [
    Theme::Standard,
    Theme::Light,
    Theme::Mono,
    Theme::Orange,
    Theme::Nord,
    Theme::Gruvbox,
    Theme::CatppuccinMocha,
    Theme::TokyoNight,
    Theme::System,
];
const ICONS: [Icons; 3] = [Icons::Nerd, Icons::Unicode, Icons::Ascii];
const SORTS: [SortKey; 4] = [SortKey::Size, SortKey::Name, SortKey::Date, SortKey::Items];
const ORDERS: [Order; 3] = [Order::Name, Order::Size, Order::Date];

/// A text being typed for the terminal or the start folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub what: Text,
    pub text: String,
    /// Why the last Enter was not accepted.
    pub error: Option<String>,
}

/// What a key in a [`Field`] asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum FieldDone {
    /// Still typing (shown differently or not).
    Typing(bool),
    Cancel,
    /// Save this (`None`: the line goes, the default applies).
    Save(Text, Option<String>),
}

impl Field {
    pub fn key(&mut self, key: KeyEvent) -> FieldDone {
        match key.code {
            KeyCode::Esc => FieldDone::Cancel,
            KeyCode::Enter => {
                let text = self.text.trim();
                if text.is_empty() {
                    return FieldDone::Save(self.what, None);
                }
                match self.what.check(text) {
                    Ok(()) => FieldDone::Save(self.what, Some(text.to_owned())),
                    Err(why) => {
                        self.error = Some(why);
                        FieldDone::Typing(true)
                    }
                }
            }
            KeyCode::Backspace => {
                self.error = None;
                FieldDone::Typing(self.text.pop().is_some())
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.error = None;
                if self.text.len() < 4096 {
                    self.text.push(c);
                }
                FieldDone::Typing(true)
            }
            _ => FieldDone::Typing(false),
        }
    }

    /// The line under the rows: the field and how to leave it.
    pub fn prompt(&self) -> String {
        let (label, empty) = match self.what {
            Text::Terminal => ("Terminal", "automatic"),
            Text::Opener => ("Opener", "xdg-open"),
            Text::Start => ("Start folder", "the home folder"),
        };
        match &self.error {
            Some(e) => format!("{label}: {}█ · not saved: {e} · Esc cancels", self.text),
            None => format!(
                "{label}: {}█ · Enter saves (empty: {empty}) · Esc cancels",
                self.text
            ),
        }
    }
}

pub struct SettingsView {
    pub selected: usize,
    /// First shown row (kept by the drawing code).
    pub offset: usize,
    /// Rows per page (set by the drawing code).
    pub page: usize,
    pub values: Values,
    /// The terminal for `t` and where it comes from.
    pub terminal: (String, &'static str),
    /// `NO_COLOR` is set: no colors, whatever the theme.
    pub no_color: bool,
    /// The terminal shows only 16 colors (themes with own colors fall
    /// back to default).
    pub few_colors: bool,
    /// No UTF-8 locale: ASCII icons, whatever the setting.
    pub ascii: bool,
    /// Where changes are saved (`None`: nowhere, HOME is not set).
    pub file: Option<PathBuf>,
    pub dry_run: bool,
    /// The Keys screen, opened from the last row.
    pub keys: Option<super::keys::KeysView>,
    /// The problems of the config file (read when the screen opened).
    pub problems: Vec<String>,
    /// The terminal or the start folder being typed.
    pub field: Option<Field>,
}

impl SettingsView {
    pub fn row(&self) -> Row {
        ROWS[self.selected.min(ROWS.len() - 1)]
    }

    pub fn move_by(&mut self, delta: isize) -> bool {
        let before = self.selected;
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(ROWS.len() - 1);
        self.selected != before
    }

    /// The setting one step from the selected row's value (forward or
    /// back); `None` on the rows that are typed or open something.
    pub fn step(&self, forward: bool) -> Option<Setting> {
        let v = &self.values;
        let p = &v.prefs;
        Some(match self.row() {
            Row::Mouse => Setting::Mouse(!v.mouse),
            Row::Theme => Setting::Theme(cycle(&THEMES, v.theme, forward)),
            Row::Icons => Setting::Icons(cycle(&ICONS, v.icons, forward)),
            Row::Look => Setting::Look(match v.look {
                Look::Flat => Look::Boxed,
                Look::Boxed => Look::Flat,
            }),
            Row::Hidden => Setting::Hidden(match v.hidden {
                None => forward,
                Some(on) => !on,
            }),
            Row::Sort => Setting::Sort(cycle(&SORTS, v.sort, forward)),
            Row::FilesSort => Setting::FilesSort(cycle(&ORDERS, v.files_sort, forward)),
            Row::FilesReverse => Setting::FilesReverse(!v.files_reverse),
            Row::DirsFirst => Setting::DirsFirst(!v.dirs_first),
            Row::Dates => Setting::Dates(!p.relative_dates),
            Row::Units => Setting::Units(match p.units {
                Units::Binary => Units::Decimal,
                Units::Decimal => Units::Binary,
            }),
            Row::SizeColors => Setting::SizeColors(!p.size_colors),
            Row::DiskBars => Setting::DiskBars(!p.disk_bars),
            Row::Sidebar => {
                let all = [SidebarMode::Auto, SidebarMode::On, SidebarMode::Off];
                Setting::Sidebar(cycle(&all, v.sidebar, forward))
            }
            Row::SidebarWidth => {
                let widths: Vec<u8> = std::iter::once(0)
                    .chain(prefs::SIDEBAR.step_by(2))
                    .collect();
                Setting::SidebarWidth(cycle(&widths, p.sidebar_width, forward))
            }
            Row::Preview => Setting::Preview(!v.preview),
            Row::History => Setting::History(!v.history),
            Row::StartView => Setting::StartView(match v.start_view {
                StartView::Files => StartView::Storage,
                StartView::Storage => StartView::Files,
            }),
            Row::Scroll => {
                let steps: Vec<u8> = prefs::SCROLL.collect();
                Setting::Scroll(cycle(&steps, p.scroll, forward))
            }
            Row::DoubleClick => {
                let times: Vec<u16> = prefs::DOUBLE_CLICK.step_by(100).collect();
                Setting::DoubleClick(cycle(&times, p.double_click_ms, forward))
            }
            Row::Start | Row::Terminal | Row::Opener | Row::Problems | Row::Keys => return None,
        })
    }

    /// The field for the selected row, if it is typed.
    pub fn field(&self) -> Option<Field> {
        let (what, text) = match self.row() {
            Row::Terminal => (
                Text::Terminal,
                match self.terminal.1 {
                    FROM_CONFIG => self.terminal.0.clone(),
                    _ => String::new(),
                },
            ),
            Row::Start => (Text::Start, self.values.start.clone().unwrap_or_default()),
            Row::Opener => (Text::Opener, self.values.opener.clone().unwrap_or_default()),
            _ => return None,
        };
        Some(Field {
            what,
            text,
            error: None,
        })
    }

    /// Label, value and a note for `row`.
    pub fn line(&self, row: Row) -> (&'static str, String, String) {
        let v = &self.values;
        let p = &v.prefs;
        let yes_no = |on: bool| if on { "on" } else { "off" }.to_owned();
        let key = |c: &str| crate::core::keys::show(crate::core::keys::Group::Files, c);
        match row {
            Row::Mouse => {
                let (value, note) = if v.mouse {
                    (
                        "on",
                        "click, double-click, wheel (Shift + drag selects text)",
                    )
                } else {
                    ("off", "the terminal selects text as usual")
                };
                ("Mouse", value.to_owned(), note.to_owned())
            }
            Row::Theme => {
                let note = if self.no_color {
                    "NO_COLOR is set: no colors are used"
                } else if self.few_colors && v.theme.own_colors() {
                    "the terminal shows 16 colors: default is used"
                } else {
                    match v.theme {
                        Theme::Standard => "the terminal's colors",
                        Theme::Light => "for a light background",
                        Theme::Mono => "no colors",
                        Theme::Orange => "the terminal's colors, orange accent",
                        Theme::Nord
                        | Theme::Gruvbox
                        | Theme::CatppuccinMocha
                        | Theme::TokyoNight => "own colors, fills the screen",
                        Theme::System => "the desktop's colors (Omarchy), follows a change",
                    }
                };
                ("Theme", v.theme.name().to_owned(), note.to_owned())
            }
            Row::Icons => {
                let note = match v.icons {
                    _ if self.ascii => "no UTF-8 locale: ASCII is used",
                    Icons::Nerd => "needs a Nerd Font in the terminal",
                    Icons::Unicode | Icons::Ascii => "file icons in Files",
                };
                ("Icons", v.icons.name().to_owned(), note.to_owned())
            }
            Row::Look => {
                let note = match v.look {
                    Look::Flat => "lists without frames, a bar for the selected row",
                    Look::Boxed => "a box around the selected row",
                };
                ("Look", v.look.name().to_owned(), note.to_owned())
            }
            Row::Hidden => {
                let (value, note) = match v.hidden {
                    None => ("not set", "Files hides them, Storage shows them"),
                    Some(true) => ("yes", "shown in Files and Storage"),
                    Some(false) => ("no", "hidden in Files and Storage"),
                };
                ("Show hidden", value.to_owned(), note.to_owned())
            }
            Row::Sort => (
                "Storage sort",
                v.sort.label().to_owned(),
                "how Storage sorts a folder".to_owned(),
            ),
            Row::FilesSort => (
                "Files sort",
                v.files_sort.label().to_owned(),
                format!("how Files sorts a folder ({} changes it for now)", key("s")),
            ),
            Row::FilesReverse => (
                "Files order",
                if v.files_reverse {
                    "reversed"
                } else {
                    "normal"
                }
                .to_owned(),
                format!("the other way round ({} flips it for now)", key("S")),
            ),
            Row::DirsFirst => (
                "Folders first",
                yes_no(v.dirs_first),
                "in Files: folders before files".to_owned(),
            ),
            Row::Dates => {
                let (value, note) = if p.relative_dates {
                    ("relative", "recent times as 5 h ago, yesterday")
                } else {
                    ("fixed", "always the date and time")
                };
                ("Dates", value.to_owned(), note.to_owned())
            }
            Row::Units => {
                let note = match p.units {
                    Units::Binary => "1 KiB = 1024 bytes (as du, ls)",
                    Units::Decimal => "1 kB = 1000 bytes",
                };
                ("Units", p.units.name().to_owned(), note.to_owned())
            }
            Row::SizeColors => (
                "Size colors",
                yes_no(p.size_colors),
                "bigger is brighter, from 1 GiB yellow, 10 GiB red".to_owned(),
            ),
            Row::DiskBars => (
                "Disk bars",
                yes_no(p.disk_bars),
                "how full a disk is, as a bar (off: the free space)".to_owned(),
            ),
            Row::Sidebar => (
                "Sidebar",
                v.sidebar.name().to_owned(),
                format!(
                    "auto: only on a screen of {}+ columns; {} for now",
                    prefs::WIDE,
                    key("b")
                ),
            ),
            Row::SidebarWidth => (
                "Sidebar width",
                match p.sidebar_width {
                    0 => "auto".to_owned(),
                    n => format!("{n} cells"),
                },
                "auto: 22 to 30 cells, by the screen width".to_owned(),
            ),
            Row::Preview => (
                "Preview",
                yes_no(v.preview),
                format!(
                    "the preview pane at the start ({} switches it now)",
                    key("p")
                ),
            ),
            Row::History => (
                "Scan history",
                yes_no(v.history),
                "folder sizes of past scans, no names, for n in Storage".to_owned(),
            ),
            Row::StartView => (
                "Start in",
                v.start_view.name().to_owned(),
                "the view at the next start (without a folder argument)".to_owned(),
            ),
            Row::Start => (
                "Start folder",
                v.start.clone().unwrap_or_else(|| "home folder".to_owned()),
                "Enter: type a folder; used at the next start".to_owned(),
            ),
            Row::Scroll => (
                "Wheel step",
                match p.scroll {
                    1 => "1 row".to_owned(),
                    n => format!("{n} rows"),
                },
                "rows per turn of the mouse wheel".to_owned(),
            ),
            Row::DoubleClick => (
                "Double click",
                format!("{} ms", p.double_click_ms),
                "two clicks within this time open a row".to_owned(),
            ),
            Row::Terminal => (
                "Terminal",
                self.terminal.0.clone(),
                format!("{}; Enter: type a program", self.terminal.1),
            ),
            Row::Opener => (
                "Opener",
                v.opener.clone().unwrap_or_else(|| "xdg-open".to_owned()),
                "opens files (o, Enter); never programs; Enter: type a program".to_owned(),
            ),
            Row::Problems => {
                let (value, note) = match self.problems.len() {
                    0 => (
                        "no problems".to_owned(),
                        "every line of the config file is used",
                    ),
                    1 => (
                        "1 problem".to_owned(),
                        "Enter: show it (the default applies there)",
                    ),
                    n => (
                        format!("{n} problems"),
                        "Enter: show them (the defaults apply there)",
                    ),
                };
                ("Config file", value, note.to_owned())
            }
            Row::Keys => {
                let n = crate::core::keys::with(|k| k.lines.len());
                let value = match n {
                    0 => "default".to_owned(),
                    1 => "1 changed".to_owned(),
                    n => format!("{n} changed"),
                };
                ("Keys", value, "Enter: the key of every action".to_owned())
            }
        }
    }
}

/// Where the terminal of the Settings screen comes from when the config
/// file names it (the field then starts with that text).
pub const FROM_CONFIG: &str = "from the config file";

/// The entry after (or before) `now` in `all`, going round.
fn cycle<T: Copy + PartialEq>(all: &[T], now: T, forward: bool) -> T {
    let i = all.iter().position(|x| *x == now).unwrap_or(0);
    let n = all.len();
    all[if forward {
        (i + 1) % n
    } else {
        (i + n - 1) % n
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(values: Values) -> SettingsView {
        SettingsView {
            selected: 0,
            offset: 0,
            page: 10,
            values,
            terminal: ("automatic".to_owned(), "the first terminal found in PATH"),
            no_color: false,
            few_colors: false,
            ascii: false,
            file: None,
            dry_run: false,
            keys: None,
            problems: Vec::new(),
            field: None,
        }
    }

    fn at(v: &mut SettingsView, row: Row) {
        v.selected = ROWS.iter().position(|r| *r == row).unwrap();
    }

    #[test]
    fn each_row_steps_through_its_values_and_the_terminal_is_only_shown() {
        let mut v = view(Values::default());
        assert_eq!(v.step(true), Some(Setting::Mouse(false)));
        assert_eq!(v.line(Row::Mouse).1, "on");
        v.values.mouse = false;
        assert_eq!(v.step(false), Some(Setting::Mouse(true)));
        assert!(v.move_by(1) && v.row() == Row::Theme);
        assert_eq!(v.step(true), Some(Setting::Theme(Theme::Light)));
        assert_eq!(v.step(false), Some(Setting::Theme(Theme::System)));
        assert!(v.move_by(1) && v.row() == Row::Icons);
        assert_eq!(v.step(true), Some(Setting::Icons(Icons::Unicode)));
        assert_eq!(v.step(false), Some(Setting::Icons(Icons::Ascii)));
        assert!(v.move_by(1) && v.row() == Row::Look);
        assert_eq!(v.step(true), Some(Setting::Look(Look::Boxed)));
        v.values.look = Look::Boxed;
        assert_eq!(v.step(false), Some(Setting::Look(Look::Flat)));
        assert_eq!(v.line(Row::Look).1, "boxed");
        v.move_by(1);
        // Not set: forward shows them, back hides them; set: the other one.
        assert_eq!(v.step(true), Some(Setting::Hidden(true)));
        assert_eq!(v.step(false), Some(Setting::Hidden(false)));
        v.values.hidden = Some(true);
        assert_eq!(v.step(true), Some(Setting::Hidden(false)));
        assert_eq!(v.line(Row::Hidden).1, "yes");
        v.move_by(1);
        assert_eq!(v.step(true), Some(Setting::Sort(SortKey::Name)));
        assert_eq!(v.step(false), Some(Setting::Sort(SortKey::Items)));
        at(&mut v, Row::Terminal);
        assert_eq!(v.step(true), None);
        assert!(v.move_by(3) && v.row() == Row::Keys && !v.move_by(1));
        assert_eq!(v.step(true), None);
        assert_eq!(v.line(Row::Keys).1, "default");
        assert!(v.move_by(-99) && v.row() == Row::Mouse);
        // What the screen says when NO_COLOR or the locale wins.
        v.no_color = true;
        v.ascii = true;
        v.values.icons = Icons::Nerd;
        assert!(v.line(Row::Theme).2.contains("NO_COLOR"));
        v.no_color = false;
        v.few_colors = true;
        v.values.theme = Theme::Nord;
        assert!(v.line(Row::Theme).2.contains("16 colors"));
        assert!(v.line(Row::Icons).2.contains("ASCII"));
        assert_eq!(v.line(Row::Icons).1, "nerd");
    }

    #[test]
    fn the_new_rows_step_within_their_bounds_and_go_round() {
        let mut v = view(Values::default());
        let step = |v: &mut SettingsView, row, forward| {
            at(v, row);
            v.step(forward).unwrap()
        };
        assert_eq!(
            step(&mut v, Row::FilesSort, true),
            Setting::FilesSort(Order::Size)
        );
        assert_eq!(
            step(&mut v, Row::FilesSort, false),
            Setting::FilesSort(Order::Date)
        );
        assert_eq!(
            step(&mut v, Row::FilesReverse, true),
            Setting::FilesReverse(true)
        );
        assert_eq!(step(&mut v, Row::DirsFirst, true), Setting::DirsFirst(true));
        assert_eq!(step(&mut v, Row::Dates, true), Setting::Dates(false));
        assert_eq!(
            step(&mut v, Row::Units, true),
            Setting::Units(Units::Decimal)
        );
        assert_eq!(
            step(&mut v, Row::SizeColors, true),
            Setting::SizeColors(false)
        );
        assert_eq!(step(&mut v, Row::DiskBars, true), Setting::DiskBars(false));
        assert_eq!(
            step(&mut v, Row::Sidebar, true),
            Setting::Sidebar(SidebarMode::On)
        );
        assert_eq!(
            step(&mut v, Row::Sidebar, false),
            Setting::Sidebar(SidebarMode::Off)
        );
        assert_eq!(step(&mut v, Row::Preview, true), Setting::Preview(true));
        assert_eq!(step(&mut v, Row::History, true), Setting::History(false));
        assert_eq!(
            step(&mut v, Row::StartView, true),
            Setting::StartView(StartView::Storage)
        );
        // Auto, then 16 to 40 by 2, round again.
        assert_eq!(
            step(&mut v, Row::SidebarWidth, true),
            Setting::SidebarWidth(16)
        );
        assert_eq!(
            step(&mut v, Row::SidebarWidth, false),
            Setting::SidebarWidth(40)
        );
        v.values.prefs.sidebar_width = 40;
        assert_eq!(
            step(&mut v, Row::SidebarWidth, true),
            Setting::SidebarWidth(0)
        );
        assert_eq!(v.line(Row::SidebarWidth).1, "40 cells");
        assert_eq!(step(&mut v, Row::Scroll, true), Setting::Scroll(4));
        v.values.prefs.scroll = 10;
        assert_eq!(step(&mut v, Row::Scroll, true), Setting::Scroll(1));
        assert_eq!(
            step(&mut v, Row::DoubleClick, true),
            Setting::DoubleClick(500)
        );
        v.values.prefs.double_click_ms = 200;
        assert_eq!(
            step(&mut v, Row::DoubleClick, false),
            Setting::DoubleClick(800)
        );
        assert_eq!(v.line(Row::DoubleClick).1, "200 ms");
        // Typed rows and the problems row step nothing.
        for row in [
            Row::Start,
            Row::Terminal,
            Row::Opener,
            Row::Problems,
            Row::Keys,
        ] {
            at(&mut v, row);
            assert_eq!(v.step(true), None, "{row:?}");
        }
        v.problems = vec!["line 3: unknown key 'x'".to_owned(), "line 4: z".to_owned()];
        assert_eq!(v.line(Row::Problems).1, "2 problems");
    }

    #[test]
    fn a_field_checks_its_text_before_it_is_saved() {
        let mut v = view(Values::default());
        at(&mut v, Row::Start);
        let mut f = v.field().unwrap();
        assert_eq!(f.text, "");
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        let code = |c| KeyEvent::new(c, KeyModifiers::NONE);
        for c in "data".chars() {
            f.key(key(c));
        }
        assert_eq!(f.key(code(KeyCode::Enter)), FieldDone::Typing(true));
        assert!(
            f.prompt().contains("not saved: is not an absolute path"),
            "{}",
            f.prompt()
        );
        f.text = "/data/My Pics".to_owned();
        assert_eq!(
            f.key(code(KeyCode::Enter)),
            FieldDone::Save(Text::Start, Some("/data/My Pics".to_owned()))
        );
        f.text.clear();
        assert_eq!(
            f.key(code(KeyCode::Enter)),
            FieldDone::Save(Text::Start, None)
        );
        assert_eq!(f.key(code(KeyCode::Esc)), FieldDone::Cancel);
        // The terminal: from the config file the field starts with it.
        at(&mut v, Row::Terminal);
        assert_eq!(v.field().unwrap().text, "");
        v.terminal = ("/opt/kitty".to_owned(), FROM_CONFIG);
        let mut f = v.field().unwrap();
        assert_eq!(f.text, "/opt/kitty");
        f.text = "kitty\u{7}".to_owned();
        assert_eq!(f.key(code(KeyCode::Enter)), FieldDone::Typing(true));
        assert!(f.error.is_some());
        // The opener: empty means xdg-open, one program only.
        at(&mut v, Row::Opener);
        assert_eq!(v.line(Row::Opener).1, "xdg-open");
        let mut f = v.field().unwrap();
        assert_eq!(f.text, "");
        f.text = "mpv --fs".to_owned();
        assert_eq!(f.key(code(KeyCode::Enter)), FieldDone::Typing(true));
        assert!(f.prompt().starts_with("Opener: mpv --fs"), "{}", f.prompt());
        f.text = "handlr".to_owned();
        assert_eq!(
            f.key(code(KeyCode::Enter)),
            FieldDone::Save(Text::Opener, Some("handlr".to_owned()))
        );
        v.values.opener = Some("handlr".to_owned());
        assert_eq!(v.field().unwrap().text, "handlr");
    }
}
