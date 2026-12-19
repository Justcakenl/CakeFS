//! Files view: a file manager for the folders on disk. Reads only what is
//! visible and never scans recursively. This module holds the state and
//! the keys; drawing is in [`ui`].

pub mod clip;
pub mod dir;
pub mod file_kind;
pub mod index;
pub mod menu;
pub mod preview;
pub mod props;
pub mod rename_many;
pub mod search;
pub mod terminal;
pub mod tree;
pub mod ui;
pub mod views;

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use crate::core::entry::Done;
use crate::core::log::Action;
use crate::core::names;
use crate::core::prefs::{self, SidebarMode};
use crate::files::dir::Kind;
use crate::files::tree::{Listing, Order, Sorting};
use crate::files::views::devices::{Devices, DevicesView};
use crate::files::views::find::FindView;
use crate::files::views::look::Here;
use crate::files::views::pinned::{PinnedView, Pins};
use crate::files::views::recents::RecentsView;
use crate::files::views::settings::SettingsView;
use crate::files::views::trash::TrashView;
use crate::storage::actions::Item;

/// What the app should do after a key in the Files view.
#[derive(Debug, PartialEq, Eq)]
pub enum Flow {
    Redraw,
    Idle,
    Quit,
    /// Switch to the Storage view.
    Storage,
    /// Scan this folder in the Storage view.
    Analyze(PathBuf),
    Help,
    /// Ask to act on the marked (or selected) entries.
    Act(Action),
    /// Rename, or create a folder or file (typed and checked in the prompt).
    Edit(EditRequest),
    /// Undo the last trash, rename or move.
    Undo,
    /// Open the trash view (`T`).
    OpenTrash,
    /// Open the recent files view (`H`).
    OpenRecents,
    /// Pin this folder, or unpin it if it is pinned (`P`, after a question).
    Pin(PathBuf),
    /// Show the properties of this entry (`I`).
    Props(PathBuf),
    /// Remove the stray `.trashinfo` files of the trash view (`C`, after
    /// a question).
    TrashStrays,
    /// Open a terminal in this folder (`t`, after a question); the second
    /// path is the folder shown.
    Terminal(PathBuf, PathBuf),
    /// In the trash view: `Restore` (`R`) or `Empty` (`D`; `E` = all rows).
    TrashAct(Action, bool),
    /// Open the Settings screen (`,`).
    OpenSettings,
    /// Paste the clipboard into this folder (`v`, after a question).
    Paste(PathBuf),
    /// Show the preview of renaming many items (Enter in their prompt).
    RenameMany(Box<rename_many::Batch>),
    /// Save this setting and use it (Settings screen).
    Setting(crate::core::config::Setting),
    /// Check, save and use this key change (Keys screen).
    Keys(crate::core::keys::KeyEdit),
    /// Save and use the terminal or the start folder (`None`: the line
    /// goes).
    Text(crate::core::config::Text, Option<String>),
    /// Show the problems of the config file.
    Problems(Vec<String>),
}

/// The key of Files that does what `default` does by default, as the user
/// bound it (for messages).
fn bound(default: &str) -> String {
    crate::core::keys::show(crate::core::keys::Group::Files, default)
}

/// The double-click time in use (config `double-click`).
pub(crate) fn double_click() -> Duration {
    Duration::from_millis(crate::core::prefs::current().double_click_ms.into())
}

/// Two clicks on the same row within this time open it (like `Enter`):
/// the default of [`double_click`] (the tests click with it).
#[cfg(test)]
pub const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// Where the last frame put things, for the mouse. Written by the drawing
/// code; a click counts only against what is on screen.
#[derive(Default)]
pub struct Hits {
    /// Drawn, and nothing changed since: else clicks are ignored until the
    /// next frame.
    pub valid: bool,
    pub list: Option<ListHit>,
    pub side: Option<SideHit>,
    /// The key hints of the bottom bar: a click does what the key does.
    pub bar: Vec<BarHit>,
}

/// One key hint in the bottom bar, as drawn: the cells it covers and the
/// default key of its action (the bar shows the key as the user bound it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarHit {
    pub y: u16,
    pub x: std::ops::Range<u16>,
    pub key: String,
}

/// The key a bottom bar hint stands for; `None` for a hint that is never
/// clicked: two keys in one (`C  M`), and deleting for good or emptying
/// the trash (`D`, `E`), which only ever start from the keyboard.
pub fn bar_key(label: &str) -> Option<KeyEvent> {
    let code = match label {
        "Tab" => KeyCode::Tab,
        "Enter" => KeyCode::Enter,
        "Esc" => KeyCode::Esc,
        "Backspace" => KeyCode::Backspace,
        "→" => KeyCode::Right,
        "←" => KeyCode::Left,
        "Space" => KeyCode::Char(' '),
        "D" | "E" => return None,
        _ => {
            let mut chars = label.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => KeyCode::Char(c),
                _ => return None,
            }
        }
    };
    Some(KeyEvent::new(code, KeyModifiers::NONE))
}

/// The rows of the list shown (folder or view), as drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListHit {
    pub area: Rect,
    pub len: usize,
    pub selected: usize,
    pub offset: usize,
    /// Drawn with a box around the selected row (`look = boxed`).
    pub boxed: bool,
}

impl ListHit {
    /// The row index on screen line `y`, column `x` (the selected row's box
    /// lines count as that row).
    pub fn index_at(&self, x: u16, y: u16) -> Option<usize> {
        let a = self.area;
        let (x, y) = (usize::from(x), usize::from(y));
        let (ax, ay) = (usize::from(a.x), usize::from(a.y));
        if x < ax || x >= ax + usize::from(a.width) || y < ay || y >= ay + usize::from(a.height) {
            return None;
        }
        // The same layout as the drawing code: a box of three lines around
        // the selected row when boxed and there are at least 8 lines.
        let h = usize::from(a.height);
        let boxed = self.boxed && h >= 8;
        let rows_fit = if boxed { h - 2 } else { h };
        let end = self.offset.saturating_add(rows_fit).min(self.len);
        let mut line = ay;
        for pos in self.offset..end {
            line += if boxed && pos == self.selected { 3 } else { 1 };
            if y < line {
                return Some(pos);
            }
        }
        None
    }
}

/// The sidebar lines that lead somewhere.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SideHit {
    pub area: Rect,
    /// (line in the area, where it leads).
    pub lines: Vec<(u16, Side)>,
    /// Its own key hints (`?` help, `b` hide), as in the bottom bar.
    pub keys: Vec<BarHit>,
}

impl SideHit {
    fn at(&self, x: u16, y: u16) -> Option<Side> {
        let a = self.area;
        let inside = x >= a.x && x - a.x < a.width && y >= a.y && y - a.y < a.height;
        inside
            .then(|| self.lines.iter().find(|(l, _)| *l == y - a.y))
            .flatten()
            .map(|(_, s)| *s)
    }
}

/// What a sidebar line leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Place(usize),
    Pin(usize),
    Device(usize),
    Recents,
    Trash,
    Pinned,
    Devices,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Rename,
    NewFolder,
    NewFile,
}

/// The name prompt of `r`, `n` and `N`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub kind: EditKind,
    /// Folder slot in the listing and its path.
    pub folder: u32,
    pub dir: PathBuf,
    /// Rename: the current name (raw bytes).
    pub old: Option<Arc<[u8]>>,
    pub text: String,
    /// Why the last Enter was not accepted.
    pub error: Option<String>,
}

/// A confirmed prompt, for the app to carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditRequest {
    pub kind: EditKind,
    pub folder: u32,
    pub dir: PathBuf,
    pub old: Option<Arc<[u8]>>,
    pub new: String,
}

pub struct Files {
    /// `None` when the folder could not be read (see `message`).
    pub listing: Option<Listing>,
    /// The folder shown (also when it could not be read).
    pub path: PathBuf,
    /// Indices in `listing.rows` that are shown (hidden and filter applied).
    pub view: Vec<u32>,
    /// Cursor position in `view`.
    pub selected: usize,
    /// First shown position in `view` (kept by the drawing code).
    pub offset: usize,
    /// Rows per page (set by the drawing code).
    pub page: usize,
    pub sorting: Sorting,
    pub show_hidden: bool,
    pub filter: String,
    pub searching: bool,
    /// `sidebar = auto|on|off`.
    pub sidebar: SidebarMode,
    /// `b`: shown or not for now, and whether the screen was wide then
    /// (with `auto`, a change between narrow and wide ends it).
    pub sidebar_set: Option<(bool, bool)>,
    /// The screen of the last frame was wide (see [`prefs::WIDE`]).
    pub wide: bool,
    /// Folders in the home folder, for the sidebar (`1`-`9` jump there).
    pub places: Vec<PathBuf>,
    /// One-line message in the status bar.
    pub message: Option<String>,
    /// The last frame left rows without details: draw again soon.
    pub pending: bool,
    /// Typing a name for a rename or a new entry.
    pub prompt: Option<Prompt>,
    /// The trash view is shown instead of the folder (`T`).
    pub trash: Option<TrashView>,
    /// The pinned folders (sidebar and the `'` list).
    pub pins: Pins,
    /// The pinned folders list is shown instead of the folder (`'`).
    pub pinned: Option<PinnedView>,
    /// The disks with their free space (sidebar and the `V` list).
    pub devices: Devices,
    /// The devices list is shown instead of the folder (`V`).
    pub devices_view: Option<DevicesView>,
    /// The preview pane is on (`p`; off at start, never on by config).
    pub preview: Option<preview::Previewer>,
    /// The recent files view is shown instead of the folder (`H`).
    pub recents: Option<RecentsView>,
    /// The Settings screen is shown instead of the folder (`,`).
    pub settings: Option<SettingsView>,
    /// The hits of a search are shown instead of the folder (`f`).
    pub find: Option<FindView>,
    /// The name index of the last search, kept for the next one.
    pub names: Option<Arc<crate::files::index::Index>>,
    /// `C` / `M`: what `v` pastes (only in memory).
    pub clip: Option<clip::Clip>,
    /// The right-click menu, while open.
    pub menu: Option<menu::Menu>,
    /// `r` with two or more marked items: the find / replace prompt.
    pub many: Option<rename_many::Batch>,
    /// Where the last frame put things (for the mouse).
    pub hits: Hits,
    /// The last click on a list row: when, and which row.
    pub last_click: Option<(Instant, usize)>,
}

impl Files {
    pub fn new(path: &Path, sorting: Sorting, show_hidden: bool) -> Files {
        let mut f = Files {
            listing: None,
            path: path.to_owned(),
            view: Vec::new(),
            selected: 0,
            offset: 0,
            page: 10,
            sorting,
            show_hidden,
            filter: String::new(),
            searching: false,
            sidebar: SidebarMode::Auto,
            sidebar_set: None,
            wide: true,
            places: Vec::new(),
            message: None,
            pending: false,
            prompt: None,
            trash: None,
            recents: None,
            pins: Pins::default(),
            pinned: None,
            devices: Devices::default(),
            devices_view: None,
            preview: None,
            settings: None,
            find: None,
            names: None,
            clip: None,
            menu: None,
            many: None,
            hits: Hits::default(),
            last_click: None,
        };
        f.go(path, None);
        f.places = home_places(f.listing.as_ref());
        f
    }

    /// Show folder `path`, with the cursor on `select` if it is there.
    pub fn go(&mut self, path: &Path, select: Option<&[u8]>) {
        self.filter.clear();
        self.searching = false;
        self.selected = 0;
        self.offset = 0;
        self.path = path.to_owned();
        match Listing::open(path, self.sorting) {
            Ok(l) => {
                self.listing = Some(l);
                self.message = None;
            }
            Err(e) => {
                self.listing = None;
                self.message = Some(format!("Cannot open {}: {e}", path.display()));
            }
        }
        self.rebuild(None);
        if let Some(name) = select {
            self.select_name(0, name);
        }
    }

    /// Path of the selected row.
    pub fn selected_path(&self) -> Option<PathBuf> {
        let (l, i) = (self.listing.as_ref()?, self.selected_row()?);
        Some(l.path(i))
    }

    pub fn selected_row(&self) -> Option<usize> {
        self.view.get(self.selected).map(|&i| i as usize)
    }

    /// Recompute the shown rows; the cursor goes to row `keep` (or the
    /// first shown row after it) or stays at the same position.
    fn rebuild(&mut self, keep: Option<usize>) {
        self.view.clear();
        let Some(l) = &self.listing else {
            return;
        };
        let needle = self.filter.to_lowercase();
        let ascii = needle.is_ascii();
        let mut skip_below: Option<u16> = None;
        for (i, r) in l.rows.iter().enumerate() {
            if let Some(d) = skip_below {
                if r.depth > d {
                    continue;
                }
                skip_below = None;
            }
            if !self.show_hidden && r.entry.hidden() {
                skip_below = Some(r.depth);
                continue;
            }
            if !needle.is_empty() && !matches(&r.entry.name, &needle, ascii) {
                continue;
            }
            self.view.push(i as u32);
        }
        if let Some(k) = keep
            && let Some(p) = self.view.iter().position(|&i| i as usize >= k)
        {
            self.selected = p;
        }
        self.selected = self.selected.min(self.view.len().saturating_sub(1));
    }

    /// Put the cursor on the entry `name` of folder number `folder`.
    fn select_name(&mut self, folder: u32, name: &[u8]) {
        let Some(l) = &self.listing else {
            return;
        };
        if let Some(p) = self.view.iter().position(|&i| {
            let r = &l.rows[i as usize];
            r.folder == folder && &*r.entry.name == name
        }) {
            self.selected = p;
        }
    }

    pub fn move_by(&mut self, delta: isize) {
        let last = self.view.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
    }

    /// `→`: open the selected folder inline, or step into it if open.
    fn right(&mut self) -> bool {
        let (Some(i), Some(l)) = (self.selected_row(), self.listing.as_mut()) else {
            return false;
        };
        if l.rows[i].open.is_some() {
            self.move_by(1);
            return true;
        }
        match l.expand(i) {
            Ok(true) => {
                self.rebuild(Some(i));
                true
            }
            Ok(false) => false,
            Err(e) => {
                self.message = Some(format!("Cannot open this folder: {e}"));
                true
            }
        }
    }

    /// `←`: close the selected folder, else go to the folder holding it,
    /// else up one folder.
    fn left(&mut self) -> bool {
        let (Some(i), Some(l)) = (self.selected_row(), self.listing.as_mut()) else {
            return self.up();
        };
        if l.collapse(i) {
            self.rebuild(Some(i));
            return true;
        }
        match l.parent(i) {
            Some(p) => {
                self.rebuild(Some(p));
                true
            }
            None => self.up(),
        }
    }

    /// Show the parent folder, with the cursor on the folder we came from.
    fn up(&mut self) -> bool {
        let Some(parent) = self.path.parent().map(Path::to_path_buf) else {
            return false;
        };
        let name = self.path.file_name().map(|n| n.as_bytes().to_vec());
        self.go(&parent, name.as_deref());
        true
    }

    /// `Enter`: show the selected folder as the new root; open a file.
    fn enter(&mut self) -> bool {
        let (Some(i), Some(l)) = (self.selected_row(), self.listing.as_ref()) else {
            return false;
        };
        let path = l.path(i);
        if l.rows[i].entry.kind == Kind::Dir {
            self.go(&path, None);
        } else {
            self.open(&path);
        }
        true
    }

    /// Open with the opener or the default application (never runs
    /// programs).
    fn open(&mut self, path: &Path) {
        self.message = Some(match crate::core::desktop::open_path(path) {
            Ok(said) | Err(said) => said,
        });
    }

    pub fn resort(&mut self, sorting: Sorting) {
        self.sorting = sorting;
        let keep = self.selected_row();
        if let Some(l) = self.listing.as_mut() {
            let id = keep.map(|i| (l.rows[i].folder, l.rows[i].entry.name.clone()));
            l.resort(sorting);
            if l.sorting_busy() {
                // Same order until the background sort is done (`tick`).
                return;
            }
            self.rebuild(None);
            if let Some((folder, name)) = id {
                self.select_name(folder, &name);
            }
        }
    }

    /// A background sort is running.
    pub fn busy(&self) -> bool {
        self.listing.as_ref().is_some_and(Listing::sorting_busy)
    }

    /// The recent files view is still reading its list, or waits for
    /// what is at the paths on screen.
    pub fn loading(&self) -> bool {
        self.recents
            .as_ref()
            .is_some_and(|v| v.loading() || v.waiting())
            || self.find.as_ref().is_some_and(FindView::running)
            || self.pins.waiting()
            || self.devices.loading()
            || self
                .preview
                .as_ref()
                .is_some_and(preview::Previewer::waiting)
    }

    /// Take a finished background sort (the cursor stays on its entry) or
    /// recent files list. Returns true when the screen changed.
    pub fn tick(&mut self) -> bool {
        let loaded = self.recents.as_mut().is_some_and(RecentsView::poll)
            | self.poll_find()
            | self.pins.poll()
            | self.devices.poll()
            | self.preview.as_mut().is_some_and(preview::Previewer::poll);
        let keep = self.selected_row();
        let Some(l) = self.listing.as_mut() else {
            return loaded;
        };
        let id = keep.map(|i| (l.rows[i].folder, l.rows[i].entry.name.clone()));
        if !l.poll_sort() {
            return loaded;
        }
        self.rebuild(None);
        if let Some((folder, name)) = id {
            self.select_name(folder, &name);
        }
        true
    }

    /// The find view's answers; a newly built index is kept.
    fn poll_find(&mut self) -> bool {
        let Some(v) = self.find.as_mut() else {
            return false;
        };
        let changed = v.poll();
        if let Some(ix) = v.take_built() {
            self.names = Some(ix);
        }
        changed
    }

    pub fn key(&mut self, key: KeyEvent) -> Flow {
        if self.menu.is_some() {
            return self.menu_key(key);
        }
        if self.prompt.is_some() {
            return self.prompt_key(key);
        }
        if self.many.is_some() {
            return self.many_key(key);
        }
        if self.find.as_ref().is_some_and(|v| v.typing) {
            return self.finding_key(key);
        }
        if self.searching {
            return self.search_key(key);
        }
        if key.code == KeyCode::Char('v') && self.in_view() {
            self.message = Some(format!(
                "{} pastes into a folder: leave this view first.",
                bound("v")
            ));
            return Flow::Redraw;
        }
        if self.trash.is_some() {
            return self.trash_key(key);
        }
        if self.recents.is_some() {
            return self.recents_key(key);
        }
        if self.find.is_some() {
            return self.find_key(key);
        }
        if self.pinned.is_some() {
            return self.pinned_key(key);
        }
        if self.devices_view.is_some() {
            return self.devices_key(key);
        }
        if self.settings.is_some() {
            return self.settings_key(key);
        }
        let had_message = self.message.take().is_some();
        let page = self.page.max(1) as isize;
        let changed = match key.code {
            KeyCode::Char('q') => return Flow::Quit,
            KeyCode::Esc if !self.filter.is_empty() => {
                self.clear_filter();
                true
            }
            // Esc never quits Files (`q` and Ctrl+C do): one Esc too many,
            // after leaving a view, must not end the program. It takes the
            // marks back; else it only clears a message.
            KeyCode::Esc => match self.listing.as_mut() {
                Some(l) if l.rows.iter().any(|r| r.marked) => {
                    l.rows.iter_mut().for_each(|r| r.marked = false);
                    true
                }
                _ => false,
            },
            KeyCode::Tab => return Flow::Storage,
            KeyCode::Char('?') => return Flow::Help,
            KeyCode::Char(',') => return Flow::OpenSettings,
            KeyCode::Char('A') => return Flow::Analyze(self.path.clone()),
            KeyCode::Char('o') => match self.selected_path() {
                Some(p) => {
                    self.open(&p);
                    true
                }
                None => false,
            },
            KeyCode::Char('y') => match self.selected_path() {
                Some(p) => {
                    self.message = Some(match crate::core::desktop::copy_text(p.as_os_str()) {
                        Ok(()) => format!("Path copied: {}", p.display()),
                        Err(e) => e,
                    });
                    true
                }
                None => false,
            },
            KeyCode::Up | KeyCode::Char('k') => self.step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.step(1),
            KeyCode::PageUp => self.step(-page),
            KeyCode::PageDown => self.step(page),
            KeyCode::Home | KeyCode::Char('g') => self.step(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.step(isize::MAX / 2),
            KeyCode::Right | KeyCode::Char('l') => self.right(),
            KeyCode::Left | KeyCode::Char('h') => self.left(),
            KeyCode::Backspace => self.up(),
            KeyCode::Enter => self.enter(),
            KeyCode::Char('s') => {
                self.resort(Sorting {
                    order: self.sorting.order.next(),
                    reverse: false,
                    ..self.sorting
                });
                self.message = Some(format!("Sorted by {}", self.sorting.order.label()));
                true
            }
            KeyCode::Char('S') => {
                self.resort(Sorting {
                    reverse: !self.sorting.reverse,
                    ..self.sorting
                });
                true
            }
            KeyCode::Char('.') => {
                self.show_hidden = !self.show_hidden;
                let keep = self.selected_row();
                self.rebuild(keep);
                true
            }
            KeyCode::Char('/') => {
                self.searching = true;
                true
            }
            KeyCode::Char('f') => {
                self.open_find();
                true
            }
            KeyCode::Char('b') => {
                self.toggle_sidebar();
                true
            }
            KeyCode::Char(' ') => self.toggle_mark(),
            KeyCode::Char('a') => self.mark_view(|_| true),
            KeyCode::Char('i') => self.mark_view(|m| !m),
            KeyCode::Char('r') => {
                let rows = self.action_rows();
                if rows.len() >= 2 {
                    self.ask_many(rows)
                } else {
                    self.ask_name(EditKind::Rename)
                }
            }
            KeyCode::Char('n') => self.ask_name(EditKind::NewFolder),
            KeyCode::Char('N') => self.ask_name(EditKind::NewFile),
            KeyCode::Char('u') => return Flow::Undo,
            KeyCode::Char('T') => return Flow::OpenTrash,
            KeyCode::Char('H') => return Flow::OpenRecents,
            KeyCode::Char('\'') => {
                self.pinned = Some(PinnedView::default());
                true
            }
            KeyCode::Char('V') => {
                self.devices_view = Some(DevicesView::default());
                true
            }
            KeyCode::Char('p') => {
                self.preview = match self.preview {
                    Some(_) => None,
                    None => Some(preview::Previewer::default()),
                };
                true
            }
            KeyCode::Char('t') => {
                // The selected folder (not a link), else the folder shown.
                let row = self.selected_row().zip(self.listing.as_ref());
                let dir = match row {
                    Some((i, l)) if l.rows[i].entry.kind == Kind::Dir => l.path(i),
                    _ => self.path.clone(),
                };
                return Flow::Terminal(dir, self.path.clone());
            }
            KeyCode::Char('I') => {
                return Flow::Props(self.selected_path().unwrap_or_else(|| self.path.clone()));
            }
            KeyCode::Char('P') => {
                // The selected folder, else the folder shown.
                let row = self.selected_row().zip(self.listing.as_ref());
                let dir = match row {
                    Some((i, l)) if l.rows[i].entry.kind == Kind::Dir => l.path(i),
                    _ => self.path.clone(),
                };
                return Flow::Pin(dir);
            }
            KeyCode::Char('c') => return Flow::Act(Action::Copy),
            KeyCode::Char('m') => return Flow::Act(Action::Move),
            KeyCode::Char(c @ ('C' | 'M')) => {
                let action = if c == 'M' { Action::Move } else { Action::Copy };
                match self.clip_paths() {
                    Ok(paths) => self.put_on_clip(
                        action,
                        paths,
                        &format!("{} pastes into the folder shown", bound("v")),
                    ),
                    Err(why) => self.message = Some(why),
                }
                true
            }
            KeyCode::Char('v') => {
                if self.clip.is_some() {
                    return Flow::Paste(self.path.clone());
                }
                self.message = Some(format!(
                    "The clipboard is empty: {} copies, {} cuts.",
                    bound("C"),
                    bound("M")
                ));
                true
            }
            KeyCode::Char('d') => return Flow::Act(Action::Trash),
            KeyCode::Char('D') => return Flow::Act(Action::Delete),
            KeyCode::Char(c @ '1'..='9') => {
                match self.places.get(c as usize - '1' as usize).cloned() {
                    Some(p) => {
                        self.go(&p, None);
                        true
                    }
                    None => false,
                }
            }
            _ => false,
        };
        if changed || had_message {
            Flow::Redraw
        } else {
            Flow::Idle
        }
    }

    /// Keys of the trash view. Only looking, marking, restoring and deleting
    /// for good; the other actions are for folders.
    fn trash_key(&mut self, key: KeyEvent) -> Flow {
        let had_message = self.message.take().is_some();
        let v = self.trash.as_mut().expect("trash view is open");
        let page = v.page.max(1) as isize;
        let changed = match key.code {
            KeyCode::Char('q') => return Flow::Quit,
            KeyCode::Tab => return Flow::Storage,
            KeyCode::Char('?') => return Flow::Help,
            KeyCode::Char(',') => return Flow::OpenSettings,
            KeyCode::Char('T' | 'h') | KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => {
                self.trash = None;
                true
            }
            KeyCode::Char('\'') => {
                self.trash = None;
                self.pinned = Some(PinnedView::default());
                true
            }
            KeyCode::Char('V') => {
                self.trash = None;
                self.devices_view = Some(DevicesView::default());
                true
            }
            KeyCode::Up | KeyCode::Char('k') => v.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => v.move_by(1),
            KeyCode::PageUp => v.move_by(-page),
            KeyCode::PageDown => v.move_by(page),
            KeyCode::Home | KeyCode::Char('g') => v.move_by(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => v.move_by(isize::MAX / 2),
            KeyCode::Char(' ') => v.toggle_mark(),
            KeyCode::Char('a') => v.mark_all(|_| true),
            KeyCode::Char('i') => v.mark_all(|m| !m),
            KeyCode::Char('b') => {
                self.toggle_sidebar();
                true
            }
            KeyCode::Char('u') => return Flow::Undo,
            KeyCode::Char('H') => return Flow::OpenRecents,
            KeyCode::Char('R') => return Flow::TrashAct(Action::Restore, false),
            KeyCode::Char('D') => return Flow::TrashAct(Action::Empty, false),
            KeyCode::Char('E') => return Flow::TrashAct(Action::Empty, true),
            KeyCode::Char('C') if v.strays.is_empty() => {
                self.message = Some("No info files without an item.".to_owned());
                true
            }
            KeyCode::Char('C') => return Flow::TrashStrays,
            KeyCode::Char('d') => {
                self.message = Some(format!(
                    "Already in the trash: {} restores, {} deletes for good.",
                    bound("R"),
                    bound("D")
                ));
                true
            }
            _ => false,
        };
        if changed || had_message {
            Flow::Redraw
        } else {
            Flow::Idle
        }
    }

    /// Keys of the recent files view: look, show in the folder, open (never
    /// run), copy the path. Nothing here changes a file.
    fn recents_key(&mut self, key: KeyEvent) -> Flow {
        let had_message = self.message.take().is_some();
        let v = self.recents.as_mut().expect("recents view is open");
        let page = v.page.max(1) as isize;
        let changed = match key.code {
            KeyCode::Char('q') => return Flow::Quit,
            KeyCode::Tab => return Flow::Storage,
            KeyCode::Char('?') => return Flow::Help,
            KeyCode::Char(',') => return Flow::OpenSettings,
            KeyCode::Char('T') => return Flow::OpenTrash,
            KeyCode::Char('u') => return Flow::Undo,
            KeyCode::Char('H' | 'h') | KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => {
                self.recents = None;
                true
            }
            KeyCode::Char('\'') => {
                self.recents = None;
                self.pinned = Some(PinnedView::default());
                true
            }
            KeyCode::Char('V') => {
                self.recents = None;
                self.devices_view = Some(DevicesView::default());
                true
            }
            KeyCode::Up | KeyCode::Char('k') => v.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => v.move_by(1),
            KeyCode::PageUp => v.move_by(-page),
            KeyCode::PageDown => v.move_by(page),
            KeyCode::Home | KeyCode::Char('g') => v.move_by(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => v.move_by(isize::MAX / 2),
            KeyCode::Char('b') => {
                self.toggle_sidebar();
                true
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.show_recent(),
            KeyCode::Char('o') => match v.selected_row() {
                Some(r) if r.here == Here::Gone => {
                    self.message = Some(format!("No longer there: {}", r.path.display()));
                    true
                }
                Some(r) => {
                    let path = r.path.clone();
                    self.open(&path);
                    true
                }
                None => false,
            },
            KeyCode::Char('y') => match v.selected_row() {
                Some(r) => {
                    self.message =
                        Some(match crate::core::desktop::copy_text(r.path.as_os_str()) {
                            Ok(()) => format!("Path copied: {}", r.path.display()),
                            Err(e) => e,
                        });
                    true
                }
                None => false,
            },
            KeyCode::Char(
                'd' | 'D' | 'm' | 'c' | 'r' | 'n' | 'N' | ' ' | 'a' | 'i' | 's' | 'S' | '.' | '/',
            ) => {
                self.message =
                    Some("Not in this list: Enter shows the file in its folder.".to_owned());
                true
            }
            _ => false,
        };
        if changed || had_message {
            Flow::Redraw
        } else {
            Flow::Idle
        }
    }

    /// Keys of the find view's hits: look, show in the folder, open (never
    /// run), copy the path, edit the text, index again. Nothing here
    /// changes a file.
    fn find_key(&mut self, key: KeyEvent) -> Flow {
        let had_message = self.message.take().is_some();
        let v = self.find.as_mut().expect("find view is open");
        let page = v.page.max(1) as isize;
        let changed = match key.code {
            KeyCode::Char('q') => return Flow::Quit,
            KeyCode::Tab => return Flow::Storage,
            KeyCode::Char('?') => return Flow::Help,
            KeyCode::Char(',') => return Flow::OpenSettings,
            KeyCode::Char('T') => return Flow::OpenTrash,
            KeyCode::Char('H') => return Flow::OpenRecents,
            KeyCode::Char('u') => return Flow::Undo,
            KeyCode::Char('h') | KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => {
                // Dropping the view stops a search that still runs.
                self.find = None;
                true
            }
            KeyCode::Char('f' | '/') => {
                v.typing = true;
                true
            }
            KeyCode::Char('F') | KeyCode::F(5) => {
                v.rebuild();
                true
            }
            KeyCode::Char(c @ ('C' | 'M')) => {
                let paths = v
                    .selected_row()
                    .map(|h| h.path.clone())
                    .into_iter()
                    .collect();
                let action = if c == 'M' { Action::Move } else { Action::Copy };
                self.put_on_clip(
                    action,
                    paths,
                    &format!("Esc, then {} pastes into a folder", bound("v")),
                );
                true
            }
            KeyCode::Up | KeyCode::Char('k') => v.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => v.move_by(1),
            KeyCode::PageUp => v.move_by(-page),
            KeyCode::PageDown => v.move_by(page),
            KeyCode::Home | KeyCode::Char('g') => v.move_by(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => v.move_by(isize::MAX / 2),
            KeyCode::Char('b') => {
                self.toggle_sidebar();
                true
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.show_found(),
            KeyCode::Char('o') => match v.selected_row() {
                Some(h) => {
                    let path = h.path.clone();
                    self.open(&path);
                    true
                }
                None => false,
            },
            KeyCode::Char('y') => match v.selected_row() {
                Some(h) => {
                    self.message =
                        Some(match crate::core::desktop::copy_text(h.path.as_os_str()) {
                            Ok(()) => format!("Path copied: {}", h.path.display()),
                            Err(e) => e,
                        });
                    true
                }
                None => false,
            },
            KeyCode::Char(
                'd' | 'D' | 'm' | 'c' | 'r' | 'n' | 'N' | ' ' | 'a' | 'i' | 's' | 'S' | '.' | 't'
                | 'P' | 'I' | 'A',
            ) => {
                self.message =
                    Some("Not in this list: Enter shows the item in its folder.".to_owned());
                true
            }
            _ => false,
        };
        if changed || had_message {
            Flow::Redraw
        } else {
            Flow::Idle
        }
    }

    /// `f`: the find view, typing, below the folder shown (the kept index
    /// when it holds this folder).
    fn open_find(&mut self) {
        let v = FindView::open(self.path.clone(), self.show_hidden, &mut self.names);
        self.close_views();
        self.find = Some(v);
        self.message = None;
    }

    /// Typing what to find: every key searches again; Enter or Down goes
    /// to the hits, Esc closes the view (and stops what runs).
    fn finding_key(&mut self, key: KeyEvent) -> Flow {
        let v = self.find.as_mut().expect("typing what to find");
        self.message = None;
        match key.code {
            KeyCode::Esc => self.find = None,
            KeyCode::Enter | KeyCode::Down if !v.rows.is_empty() => v.typing = false,
            KeyCode::F(5) => v.rebuild(),
            KeyCode::Backspace => {
                if v.text.pop().is_none() {
                    return Flow::Idle;
                }
                v.ask();
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                v.text.push(c);
                v.ask();
            }
            _ => return Flow::Idle,
        }
        Flow::Redraw
    }

    /// The selected hit in its folder, with the cursor on it.
    fn show_found(&mut self) -> bool {
        let Some(h) = self.find.as_ref().and_then(FindView::selected_row) else {
            return false;
        };
        let path = h.path.clone();
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return false;
        };
        self.find = None;
        self.go(dir, Some(name.as_bytes()));
        if self.listing.is_some() && self.selected_path().as_deref() != Some(&*path) {
            let hidden = name.as_bytes().starts_with(b".") && !self.show_hidden;
            self.message = Some(if hidden {
                "It is hidden: press . to show hidden files.".to_owned()
            } else {
                format!("No longer there: {}", path.display())
            });
        }
        true
    }

    /// A view (trash, recents, find, pinned, devices) is shown instead of
    /// the folder.
    /// Whether the sidebar shows: `b` for now, else the setting (`auto`:
    /// on a wide screen).
    pub fn sidebar_shown(&self) -> bool {
        match (self.sidebar_set, self.sidebar) {
            (Some((on, wide)), mode) if wide == self.wide || mode != SidebarMode::Auto => on,
            (_, SidebarMode::Auto) => self.wide,
            (_, mode) => mode == SidebarMode::On,
        }
    }

    /// `b`: show or hide the sidebar for now.
    fn toggle_sidebar(&mut self) {
        self.sidebar_set = Some((!self.sidebar_shown(), self.wide));
    }

    /// A frame of `w` x `h` cells: with `sidebar = auto`, a change between
    /// narrow and wide ends what `b` chose.
    pub fn screen_size(&mut self, w: u16, h: u16) {
        self.wide = w >= prefs::WIDE && h >= prefs::TALL;
        if self.sidebar == SidebarMode::Auto
            && self.sidebar_set.is_some_and(|(_, wide)| wide != self.wide)
        {
            self.sidebar_set = None;
        }
    }

    /// `C` / `M`: replace the clipboard with `paths` (the marks stay).
    fn put_on_clip(&mut self, action: Action, paths: Vec<PathBuf>, how: &str) {
        self.message = Some(match clip::Clip::take(action, paths) {
            Ok((c, line)) => {
                self.clip = Some(c);
                format!("{line} · {how}")
            }
            Err(why) => why,
        });
    }

    /// A job moved, trashed or deleted `gone`: those are no longer on the
    /// clipboard.
    pub fn forget_clipped(&mut self, gone: &[PathBuf]) {
        if let Some(c) = self.clip.as_mut()
            && !c.forget(gone)
        {
            self.clip = None;
        }
    }

    /// A text field takes the keys (a prompt, the filter, a typed find, a
    /// settings field or a key being captured): keys are not translated,
    /// and a click on a key hint does nothing.
    pub fn typing(&self) -> bool {
        self.prompt.is_some()
            || self.many.is_some()
            || self.find.as_ref().is_some_and(|v| v.typing)
            || self.searching
            || self.settings.as_ref().is_some_and(|s| {
                s.field.is_some()
                    || s.keys
                        .as_ref()
                        .is_some_and(|k| k.state != views::keys::State::List)
            })
    }

    pub fn in_view(&self) -> bool {
        self.trash.is_some()
            || self.recents.is_some()
            || self.find.is_some()
            || self.pinned.is_some()
            || self.devices_view.is_some()
            || self.settings.is_some()
    }

    /// A left click at `x`, `y` (no modifier keys; the app sends none while
    /// a dialog, prompt or filter is open). A row: select it; the same row
    /// again within [`DOUBLE_CLICK`]: `Enter` (not in the trash or the
    /// settings: there a click only selects). A sidebar line: go there.
    /// Nothing else; never an action that changes a file.
    pub fn click(&mut self, x: u16, y: u16, now: Instant) -> Flow {
        if !self.hits.valid {
            return Flow::Idle;
        }
        // The menu: a line chooses it; a click elsewhere only closes it.
        if let Some(m) = self.menu.as_mut() {
            return match m.line_at(x, y) {
                Some(n) if m.items.get(n).is_some_and(|i| i.on) => {
                    m.selected = n;
                    self.choose()
                }
                _ if m.covers(x, y) => Flow::Idle,
                _ => {
                    self.menu = None;
                    Flow::Redraw
                }
            };
        }
        // The sidebar's own hints (`?` help, `b` hide): their key.
        let side_key = self
            .hits
            .side
            .as_ref()
            .and_then(|s| s.keys.iter().find(|b| b.y == y && b.x.contains(&x)))
            .and_then(|b| bar_key(&b.key));
        if let Some(key) = side_key.filter(|_| !self.typing()) {
            self.last_click = None;
            return self.key(key);
        }
        if let Some(side) = self.hits.side.as_ref().and_then(|s| s.at(x, y)) {
            self.last_click = None;
            return self.side_click(side);
        }
        // A key hint of the bottom bar: its key (the default one, so the
        // action, whatever key the user gave it).
        let hint = self.hits.bar.iter().find(|b| b.y == y && b.x.contains(&x));
        if let Some(key) = hint.and_then(|b| bar_key(&b.key)) {
            self.last_click = None;
            return self.key(key);
        }
        let Some(i) = self.hits.list.and_then(|l| l.index_at(x, y)) else {
            return Flow::Idle;
        };
        let again = self
            .last_click
            .is_some_and(|(t, j)| j == i && now.saturating_duration_since(t) <= double_click());
        if again {
            self.last_click = None;
            if self.trash.is_some() || self.settings.is_some() {
                return Flow::Idle;
            }
            return self.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        }
        self.last_click = Some((now, i));
        if self.select(i) {
            Flow::Redraw
        } else {
            Flow::Idle
        }
    }

    /// A right click at `x`, `y`: on a row, select it and open its menu; on
    /// the empty space below the rows of a folder, the folder's menu. Not
    /// in the devices and settings views (nothing there to act on).
    pub fn right_click(&mut self, x: u16, y: u16) -> Flow {
        self.menu = None;
        if !self.hits.valid || self.settings.is_some() || self.devices_view.is_some() {
            return Flow::Idle;
        }
        let Some(list) = self.hits.list else {
            return Flow::Idle;
        };
        let a = list.area;
        if x < a.x || x >= a.x + a.width || y < a.y || y >= a.y + a.height {
            return Flow::Idle;
        }
        let place = if self.trash.is_some() {
            menu::Place::Trash
        } else if self.recents.is_some() {
            menu::Place::Recents
        } else if self.find.is_some() {
            menu::Place::Find
        } else if self.pinned.is_some() {
            menu::Place::Pinned
        } else {
            menu::Place::Folder
        };
        let facts = menu::Facts {
            place,
            dir: false,
            clipboard: self.clip.is_some(),
            hidden_shown: self.show_hidden,
            marked: match &self.trash {
                Some(v) => v.marked(),
                None if self.in_view() => 0,
                None => self.marked(),
            },
        };
        self.menu = Some(match list.index_at(x, y) {
            Some(i) => {
                self.select(i);
                let dir = place == menu::Place::Folder
                    && self
                        .selected_row()
                        .zip(self.listing.as_ref())
                        .is_some_and(|(r, l)| l.rows[r].entry.kind == Kind::Dir);
                menu::Menu::for_row((x, y), menu::Facts { dir, ..facts })
            }
            None if place == menu::Place::Folder && self.listing.is_some() => {
                menu::Menu::for_folder((x, y), facts)
            }
            None => return Flow::Idle,
        });
        self.last_click = None;
        Flow::Redraw
    }

    /// Keys while the menu is open: up / down, Enter chooses, Esc closes;
    /// every other key does nothing.
    fn menu_key(&mut self, key: KeyEvent) -> Flow {
        let m = self.menu.as_mut().expect("the menu is open");
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => self.menu = None,
            KeyCode::Up | KeyCode::Char('k') => m.step(-1),
            KeyCode::Down | KeyCode::Char('j') => m.step(1),
            KeyCode::Enter => return self.choose(),
            _ => return Flow::Idle,
        }
        Flow::Redraw
    }

    /// Do the selected line of the menu: exactly its key (and close it).
    pub fn choose(&mut self) -> Flow {
        let Some(m) = self.menu.take() else {
            return Flow::Idle;
        };
        let item = m.items[m.selected];
        if !item.on {
            return Flow::Redraw;
        }
        let k = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let flow = match item.act {
            menu::Act::Key(c) => self.key(k(KeyCode::Char(c))),
            menu::Act::Enter => self.key(k(KeyCode::Enter)),
            menu::Act::TerminalHere => Flow::Terminal(self.path.clone(), self.path.clone()),
            menu::Act::FolderProps => Flow::Props(self.path.clone()),
        };
        // The menu is gone: the screen changes even when the key did not.
        if flow == Flow::Idle {
            Flow::Redraw
        } else {
            flow
        }
    }

    /// The mouse wheel: three rows up (`-1`) or down (`1`), like the keys.
    pub fn wheel(&mut self, dir: isize) -> Flow {
        let code = if dir < 0 { KeyCode::Up } else { KeyCode::Down };
        let mut flow = Flow::Idle;
        for _ in 0..crate::core::prefs::current().scroll {
            if self.key(KeyEvent::new(code, KeyModifiers::NONE)) == Flow::Redraw {
                flow = Flow::Redraw;
            }
        }
        flow
    }

    /// Put the cursor of the list shown on row `i`.
    fn select(&mut self, i: usize) -> bool {
        let slot = if let Some(v) = self.trash.as_mut() {
            &mut v.selected
        } else if let Some(v) = self.recents.as_mut() {
            &mut v.selected
        } else if let Some(v) = self.find.as_mut() {
            &mut v.selected
        } else if let Some(v) = self.pinned.as_mut() {
            &mut v.selected
        } else if let Some(v) = self.devices_view.as_mut() {
            &mut v.selected
        } else if let Some(v) = self.settings.as_mut() {
            match v.keys.as_mut() {
                Some(k) => {
                    // A click ends a question: nothing is changed.
                    k.state = crate::files::views::keys::State::List;
                    &mut k.selected
                }
                None => &mut v.selected,
            }
        } else {
            &mut self.selected
        };
        let changed = *slot != i;
        *slot = i;
        changed
    }

    /// Close the trash, recents, find, pinned, devices or settings view.
    pub fn close_views(&mut self) {
        self.trash = None;
        self.recents = None;
        self.find = None;
        self.pinned = None;
        self.devices_view = None;
        self.settings = None;
    }

    /// A click on a sidebar line: the same as its key (or `Enter` on it in
    /// its list).
    fn side_click(&mut self, side: Side) -> Flow {
        let path = match side {
            Side::Recents => return Flow::OpenRecents,
            Side::Trash => return Flow::OpenTrash,
            Side::Settings => return Flow::OpenSettings,
            Side::Pinned => {
                self.close_views();
                self.pinned = Some(PinnedView::default());
                return Flow::Redraw;
            }
            Side::Devices => {
                self.close_views();
                self.devices_view = Some(DevicesView::default());
                return Flow::Redraw;
            }
            Side::Place(i) => self.places.get(i).cloned(),
            Side::Pin(i) => self.pins.rows.get(i).map(|p| p.path.clone()),
            Side::Device(i) => self.devices.list.get(i).map(|d| d.mount_point.clone()),
        };
        match path {
            Some(p) => {
                self.close_views();
                self.go(&p, None);
                Flow::Redraw
            }
            None => Flow::Idle,
        }
    }

    /// Show or hide hidden entries (the Settings screen).
    pub fn set_hidden(&mut self, on: bool) {
        if self.show_hidden != on {
            self.show_hidden = on;
            let keep = self.selected_row();
            self.rebuild(keep);
        }
    }

    /// Keys of the Settings screen: choose a row, step its value (the app
    /// saves it), or leave. Nothing else.
    fn settings_key(&mut self, key: KeyEvent) -> Flow {
        let had_message = self.message.take().is_some();
        let v = self.settings.as_mut().expect("settings are open");
        if let Some(field) = v.field.as_mut() {
            use crate::files::views::settings::FieldDone;
            return match field.key(key) {
                FieldDone::Typing(changed) if changed || had_message => Flow::Redraw,
                FieldDone::Typing(_) => Flow::Idle,
                FieldDone::Cancel => {
                    v.field = None;
                    Flow::Redraw
                }
                FieldDone::Save(t, value) => {
                    v.field = None;
                    Flow::Text(t, value)
                }
            };
        }
        if let Some(k) = v.keys.as_mut() {
            use crate::files::views::keys::Outcome;
            let changed = match k.key(key) {
                Outcome::Redraw(changed) => changed,
                Outcome::Close => {
                    v.keys = None;
                    true
                }
                Outcome::Save(edit) => return Flow::Keys(edit),
                Outcome::Say(text) => {
                    self.message = Some(text);
                    true
                }
                Outcome::Pass => match key.code {
                    KeyCode::Char('q') => return Flow::Quit,
                    KeyCode::Char('?') => return Flow::Help,
                    _ => return Flow::Storage,
                },
            };
            return if changed || had_message {
                Flow::Redraw
            } else {
                Flow::Idle
            };
        }
        let changed = match key.code {
            KeyCode::Char('q') => return Flow::Quit,
            KeyCode::Tab => return Flow::Storage,
            KeyCode::Char('?') => return Flow::Help,
            KeyCode::Char('T') => return Flow::OpenTrash,
            KeyCode::Char('H') => return Flow::OpenRecents,
            KeyCode::Char('u') => return Flow::Undo,
            KeyCode::Char(',') | KeyCode::Esc | KeyCode::Backspace => {
                self.settings = None;
                true
            }
            KeyCode::Char('\'') => {
                self.settings = None;
                self.pinned = Some(PinnedView::default());
                true
            }
            KeyCode::Char('V') => {
                self.settings = None;
                self.devices_view = Some(DevicesView::default());
                true
            }
            KeyCode::Up | KeyCode::Char('k') => v.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => v.move_by(1),
            KeyCode::Home | KeyCode::Char('g') | KeyCode::PageUp => v.move_by(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') | KeyCode::PageDown => v.move_by(isize::MAX / 2),
            KeyCode::Char('b') => {
                self.toggle_sidebar();
                true
            }
            KeyCode::Enter
            | KeyCode::Char(' ' | 'l')
            | KeyCode::Right
            | KeyCode::Left
            | KeyCode::Char('h') => {
                let forward = !matches!(key.code, KeyCode::Left | KeyCode::Char('h'));
                if v.row() == crate::files::views::settings::Row::Keys {
                    if forward {
                        v.keys = Some(Default::default());
                    }
                    return Flow::Redraw;
                }
                if let Some(s) = v.step(forward) {
                    return Flow::Setting(s);
                }
                if !forward {
                    return Flow::Idle;
                }
                if v.row() == crate::files::views::settings::Row::Problems {
                    if v.problems.is_empty() {
                        self.message = Some("Every line of the config file is used.".to_owned());
                        return Flow::Redraw;
                    }
                    return Flow::Problems(v.problems.clone());
                }
                v.field = v.field();
                true
            }
            KeyCode::Char(
                'd' | 'D' | 'm' | 'c' | 'r' | 'n' | 'N' | 'a' | 'i' | 's' | 'S' | '.' | '/' | 'o'
                | 'P' | 'y',
            ) => {
                self.message = Some("Not in this list: Enter changes the setting.".to_owned());
                true
            }
            _ => false,
        };
        if changed || had_message {
            Flow::Redraw
        } else {
            Flow::Idle
        }
    }

    /// Keys of the devices list: go to a disk, copy where it is mounted.
    /// Read-only: nothing is mounted or unmounted.
    fn devices_key(&mut self, key: KeyEvent) -> Flow {
        let had_message = self.message.take().is_some();
        let v = self.devices_view.as_mut().expect("devices list is open");
        let (len, page) = (self.devices.list.len(), v.page.max(1) as isize);
        let selected = self
            .devices
            .list
            .get(v.selected)
            .map(|d| d.mount_point.clone());
        let changed = match key.code {
            KeyCode::Char('q') => return Flow::Quit,
            KeyCode::Tab => return Flow::Storage,
            KeyCode::Char('?') => return Flow::Help,
            KeyCode::Char(',') => return Flow::OpenSettings,
            KeyCode::Char('T') => return Flow::OpenTrash,
            KeyCode::Char('H') => return Flow::OpenRecents,
            KeyCode::Char('u') => return Flow::Undo,
            KeyCode::Char('\'') => {
                self.devices_view = None;
                self.pinned = Some(PinnedView::default());
                true
            }
            KeyCode::Char('V' | 'h') | KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => {
                self.devices_view = None;
                true
            }
            KeyCode::Up | KeyCode::Char('k') => v.move_by(len, -1),
            KeyCode::Down | KeyCode::Char('j') => v.move_by(len, 1),
            KeyCode::PageUp => v.move_by(len, -page),
            KeyCode::PageDown => v.move_by(len, page),
            KeyCode::Home | KeyCode::Char('g') => v.move_by(len, isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => v.move_by(len, isize::MAX / 2),
            KeyCode::Char('b') => {
                self.toggle_sidebar();
                true
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => match selected {
                Some(path) => {
                    self.devices_view = None;
                    self.go(&path, None);
                    true
                }
                None => false,
            },
            KeyCode::Char('y') => match selected {
                Some(path) => {
                    self.message = Some(match crate::core::desktop::copy_text(path.as_os_str()) {
                        Ok(()) => format!("Path copied: {}", path.display()),
                        Err(e) => e,
                    });
                    true
                }
                None => false,
            },
            KeyCode::Char(
                'd' | 'D' | 'm' | 'c' | 'r' | 'n' | 'N' | ' ' | 'a' | 'i' | 's' | 'S' | '.' | '/'
                | 'o' | 'P',
            ) => {
                self.message = Some("Not in this list: Enter opens the disk.".to_owned());
                true
            }
            _ => false,
        };
        if changed || had_message {
            Flow::Redraw
        } else {
            Flow::Idle
        }
    }

    /// Keys of the pinned folders list: go to a folder, unpin it (`P`),
    /// copy its path.
    fn pinned_key(&mut self, key: KeyEvent) -> Flow {
        let had_message = self.message.take().is_some();
        let v = self.pinned.as_mut().expect("pinned list is open");
        let (len, page) = (self.pins.rows.len(), v.page.max(1) as isize);
        let selected = self
            .pins
            .rows
            .get(v.selected)
            .map(|p| (p.path.clone(), p.here));
        let changed = match key.code {
            KeyCode::Char('q') => return Flow::Quit,
            KeyCode::Tab => return Flow::Storage,
            KeyCode::Char('?') => return Flow::Help,
            KeyCode::Char(',') => return Flow::OpenSettings,
            KeyCode::Char('T') => return Flow::OpenTrash,
            KeyCode::Char('H') => return Flow::OpenRecents,
            KeyCode::Char('u') => return Flow::Undo,
            KeyCode::Char('\'' | 'h') | KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => {
                self.pinned = None;
                true
            }
            KeyCode::Char('V') => {
                self.pinned = None;
                self.devices_view = Some(DevicesView::default());
                true
            }
            KeyCode::Up | KeyCode::Char('k') => v.move_by(len, -1),
            KeyCode::Down | KeyCode::Char('j') => v.move_by(len, 1),
            KeyCode::PageUp => v.move_by(len, -page),
            KeyCode::PageDown => v.move_by(len, page),
            KeyCode::Home | KeyCode::Char('g') => v.move_by(len, isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => v.move_by(len, isize::MAX / 2),
            KeyCode::Char('b') => {
                self.toggle_sidebar();
                true
            }
            KeyCode::Char('P') => match selected {
                Some((path, _)) => return Flow::Pin(path),
                None => false,
            },
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => match selected {
                Some((path, Here::Gone)) => {
                    self.message = Some(format!("No longer there: {}", path.display()));
                    true
                }
                Some((path, Here::Is(kind, _))) if kind != Kind::Dir => {
                    self.message = Some(format!("Not a folder: {}", path.display()));
                    true
                }
                Some((path, _)) => {
                    self.pinned = None;
                    self.go(&path, None);
                    true
                }
                None => false,
            },
            KeyCode::Char('y') => match selected {
                Some((path, _)) => {
                    self.message = Some(match crate::core::desktop::copy_text(path.as_os_str()) {
                        Ok(()) => format!("Path copied: {}", path.display()),
                        Err(e) => e,
                    });
                    true
                }
                None => false,
            },
            KeyCode::Char(
                'd' | 'D' | 'm' | 'c' | 'r' | 'n' | 'N' | ' ' | 'a' | 'i' | 's' | 'S' | '.' | '/'
                | 'o',
            ) => {
                self.message =
                    Some("Not in this list: Enter opens the folder, P unpins it.".to_owned());
                true
            }
            _ => false,
        };
        if changed || had_message {
            Flow::Redraw
        } else {
            Flow::Idle
        }
    }

    /// Enter in the recent files view: a folder opens, anything else is
    /// shown selected in its folder. A path that is gone stays listed.
    fn show_recent(&mut self) -> bool {
        let Some(r) = self.recents.as_ref().and_then(RecentsView::selected_row) else {
            return false;
        };
        let path = r.path.clone();
        match r.here {
            Here::Gone => {
                self.message = Some(format!("No longer there: {}", path.display()));
            }
            Here::Is(Kind::Dir, _) => {
                self.recents = None;
                self.go(&path, None);
            }
            // Anything else, also when not known yet (no answer).
            _ => {
                let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                    return false;
                };
                self.recents = None;
                self.go(dir, Some(name.as_bytes()));
                if self.listing.is_some() && self.selected_path().as_deref() != Some(&*path) {
                    self.message = Some("It is hidden: press . to show hidden files.".to_owned());
                }
            }
        }
        true
    }

    /// Open the name prompt. New entries go into the folder that holds the
    /// selected row (the shown folder when the list is empty).
    fn ask_name(&mut self, kind: EditKind) -> bool {
        let Some(l) = self.listing.as_ref() else {
            return false;
        };
        let row = self.selected_row().map(|i| &l.rows[i]);
        if kind == EditKind::Rename && row.is_none() {
            return false;
        }
        let folder = row.map_or(0, |r| r.folder);
        let old = row
            .filter(|_| kind == EditKind::Rename)
            .map(|r| r.entry.name.clone());
        let text = old
            .as_deref()
            .map(|n| String::from_utf8_lossy(n).into_owned())
            .unwrap_or_default();
        self.prompt = Some(Prompt {
            kind,
            folder,
            dir: l.folders[folder as usize].path.clone(),
            old,
            text,
            error: None,
        });
        true
    }

    /// `r` with marks: open the find / replace prompt for `rows` (all in
    /// one folder, at most [`rename_many::LIMIT`]).
    fn ask_many(&mut self, rows: Vec<usize>) -> bool {
        let Some(l) = self.listing.as_ref() else {
            return false;
        };
        if rows.len() > rename_many::LIMIT {
            self.message = Some(format!(
                "At most {} items can be renamed at once ({} marked); nothing was done.",
                crate::ui::group(rename_many::LIMIT as u64),
                crate::ui::group(rows.len() as u64)
            ));
            return true;
        }
        let folder = l.rows[rows[0]].folder;
        if rows.iter().any(|&i| l.rows[i].folder != folder) {
            self.message =
                Some("Renaming many works within one folder: mark items of one folder.".to_owned());
            return true;
        }
        self.many = Some(rename_many::Batch {
            dir: l.folders[folder as usize].path.clone(),
            names: rows
                .iter()
                .map(|&i| Arc::clone(&l.rows[i].entry.name))
                .collect(),
            rows: rows.iter().map(|&i| i as u32).collect(),
            find: String::new(),
            replace: String::new(),
            field: rename_many::Field::Find,
            error: None,
        });
        true
    }

    fn many_key(&mut self, key: KeyEvent) -> Flow {
        use rename_many::Field;
        let b = self.many.as_mut().expect("prompt is open");
        let text = match b.field {
            Field::Find => &mut b.find,
            Field::Replace => &mut b.replace,
        };
        match key.code {
            KeyCode::Esc => {
                self.many = None;
                self.message = Some("Cancelled: nothing was done.".to_owned());
            }
            KeyCode::Tab | KeyCode::BackTab => {
                b.field = match b.field {
                    Field::Find => Field::Replace,
                    Field::Replace => Field::Find,
                };
            }
            KeyCode::Enter => {
                if b.find.is_empty() {
                    b.error = Some("Type the text to find first.".to_owned());
                    b.field = Field::Find;
                    return Flow::Redraw;
                }
                let b = self.many.take().expect("prompt is open");
                return Flow::RenameMany(Box::new(b));
            }
            KeyCode::Backspace => {
                text.pop();
                b.error = None;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                text.push(c);
                b.error = None;
            }
            _ => return Flow::Idle,
        }
        Flow::Redraw
    }

    /// Done renames (old path -> new path in the same folder) keep their
    /// place on the clipboard under the new name.
    pub fn follow_renames(&mut self, done: &[(PathBuf, PathBuf)]) {
        if let Some(c) = self.clip.as_mut() {
            c.follow(done);
        }
    }

    fn prompt_key(&mut self, key: KeyEvent) -> Flow {
        let p = self.prompt.as_mut().expect("prompt is open");
        match key.code {
            KeyCode::Esc => {
                self.prompt = None;
                self.message = Some("Cancelled: nothing was done.".to_owned());
            }
            KeyCode::Enter => {
                if let Err(e) = names::check(&p.text) {
                    p.error = Some(format!("{e}"));
                    return Flow::Redraw;
                }
                let p = self.prompt.take().expect("prompt is open");
                return Flow::Edit(EditRequest {
                    kind: p.kind,
                    folder: p.folder,
                    dir: p.dir,
                    old: p.old,
                    new: p.text,
                });
            }
            KeyCode::Backspace => {
                p.text.pop();
                p.error = None;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                p.text.push(c);
                p.error = None;
            }
            _ => return Flow::Idle,
        }
        Flow::Redraw
    }

    /// The outcome of `req`: update the list without reading the folder
    /// again and put the cursor on the entry. An error reopens the prompt
    /// with the typed name, so it can be corrected.
    pub fn edited(&mut self, req: EditRequest, result: Result<Done, String>) {
        let (did, would) = match req.kind {
            EditKind::Rename => ("Renamed to", "rename to"),
            EditKind::NewFolder => ("Created folder", "create folder"),
            EditKind::NewFile => ("Created file", "create file"),
        };
        match result {
            Err(e) => {
                self.prompt = Some(Prompt {
                    kind: req.kind,
                    folder: req.folder,
                    dir: req.dir,
                    old: req.old,
                    text: req.new,
                    error: Some(e),
                });
            }
            Ok(Done::DryRun) => {
                self.message = Some(format!(
                    "DRY-RUN: would {would} '{}'; nothing was changed",
                    req.new
                ));
            }
            Ok(Done::Done) => {
                let Some(l) = self.listing.as_mut() else {
                    return;
                };
                let new = req.new.as_bytes();
                let placed = match (req.kind, &req.old) {
                    (EditKind::Rename, Some(old)) => l.renamed(req.folder, old, new),
                    (EditKind::NewFolder, _) => l.added(req.folder, new, Kind::Dir),
                    (_, _) => l.added(req.folder, new, Kind::File),
                };
                self.rebuild(None);
                if placed.is_some() {
                    self.select_name(req.folder, new);
                }
                let hidden = !self.show_hidden && new.first() == Some(&b'.');
                self.message = Some(if hidden {
                    format!("{did} '{}' (hidden: press . to show it)", req.new)
                } else {
                    format!("{did} '{}'", req.new)
                });
            }
        }
    }

    /// Space: toggle the mark on the selected entry and move down.
    fn toggle_mark(&mut self) -> bool {
        let (Some(i), Some(l)) = (self.selected_row(), self.listing.as_mut()) else {
            return false;
        };
        l.rows[i].marked = !l.rows[i].marked;
        self.move_by(1);
        true
    }

    /// `a` / `i`: set the mark of every shown entry to `f(old mark)`.
    fn mark_view(&mut self, f: impl Fn(bool) -> bool) -> bool {
        let Some(l) = self.listing.as_mut() else {
            return false;
        };
        for &i in &self.view {
            let r = &mut l.rows[i as usize];
            r.marked = f(r.marked);
        }
        true
    }

    /// Number of marked entries.
    pub fn marked(&self) -> usize {
        self.listing
            .as_ref()
            .map_or(0, |l| l.rows.iter().filter(|r| r.marked).count())
    }

    /// What `d`/`D` act on: the marked entries, or else the selected one.
    /// A marked entry inside a marked folder goes with its folder.
    pub fn action_items(&mut self) -> Vec<Item> {
        let rows = self.action_rows();
        let Some(l) = self.listing.as_mut() else {
            return Vec::new();
        };
        rows.into_iter()
            .map(|i| {
                // Folders are not measured (no recursive scan here).
                let size = match l.rows[i].entry.kind {
                    Kind::Dir => 0,
                    _ => l.stat(i).size,
                };
                Item {
                    id: i as u32,
                    path: l.path(i),
                    size,
                    entries: 0,
                }
            })
            .collect()
    }

    /// The rows `d`, `c`, `C`... act on: the marked ones (not those inside
    /// a marked folder), or else the selected one.
    fn action_rows(&self) -> Vec<usize> {
        let selected = self.selected_row();
        let Some(l) = self.listing.as_ref() else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        let mut inside: Option<u16> = None;
        for (i, r) in l.rows.iter().enumerate() {
            if inside.is_some_and(|d| r.depth > d) {
                continue;
            }
            inside = None;
            if r.marked {
                rows.push(i);
                inside = Some(r.depth);
            }
        }
        if rows.is_empty() {
            rows.extend(selected);
        }
        rows
    }

    /// `C` / `M` in the folder: the paths of [`Self::action_rows`], or a
    /// line saying why not (more than [`clip::LIMIT`]: refused before any
    /// path is made).
    fn clip_paths(&self) -> Result<Vec<PathBuf>, String> {
        let rows = self.action_rows();
        let Some(l) = self.listing.as_ref() else {
            return Ok(Vec::new());
        };
        clip::fits(rows.len())?;
        Ok(rows.into_iter().map(|i| l.path(i)).collect())
    }

    /// Entries at `paths` were made (moved or copied here): add the ones in
    /// a folder that is shown, without reading that folder again.
    pub fn arrived(&mut self, paths: &[PathBuf]) {
        let keep = self.selected_row().map(|i| {
            let l = self.listing.as_ref().expect("a selected row has a listing");
            l.path(i)
        });
        let Some(l) = self.listing.as_mut() else {
            return;
        };
        let mut any = false;
        for p in paths {
            let (Some(dir), Some(name)) = (p.parent(), p.file_name()) else {
                continue;
            };
            let Some(slot) = l.slot_of(dir) else {
                // A closed folder in the list: its item count is stale.
                any |= l.recount(dir);
                continue;
            };
            let kind = match std::fs::symlink_metadata(p).map(|m| m.file_type()) {
                Ok(t) if t.is_symlink() => Kind::Symlink,
                Ok(t) if t.is_dir() => Kind::Dir,
                Ok(t) if t.is_file() => Kind::File,
                Ok(_) => Kind::Other,
                Err(_) => continue, // gone again meanwhile
            };
            any |= l.added(slot, name.as_bytes(), kind).is_some();
        }
        if any {
            let keep = keep.and_then(|k| (0..l.rows.len()).find(|&i| l.path(i) == k));
            self.rebuild(keep);
        }
    }

    /// Entries at `paths` are gone (deleted, trashed, moved away): take them
    /// out of the list without reading the folder again.
    pub fn removed(&mut self, paths: &[PathBuf]) {
        let keep = self.selected_row();
        let Some(l) = self.listing.as_mut() else {
            return;
        };
        let gone: std::collections::HashSet<PathBuf> = paths.iter().cloned().collect();
        // Rows before the cursor that go away shift it up.
        let before = keep.map_or(0, |k| (0..k).filter(|&i| gone.contains(&l.path(i))).count());
        l.remove(&gone);
        // Out of a closed folder in the list: its item count is stale.
        for p in paths {
            if let Some(dir) = p.parent() {
                l.recount(dir);
            }
        }
        self.rebuild(keep.map(|k| k.saturating_sub(before)));
    }

    fn step(&mut self, delta: isize) -> bool {
        let before = self.selected;
        self.move_by(delta);
        self.selected != before
    }

    fn clear_filter(&mut self) {
        self.filter.clear();
        self.searching = false;
        let keep = self.selected_row();
        self.rebuild(keep);
    }

    fn search_key(&mut self, key: KeyEvent) -> Flow {
        match key.code {
            KeyCode::Esc => self.clear_filter(),
            KeyCode::Enter => self.searching = false,
            KeyCode::Backspace => {
                self.filter.pop();
                self.selected = 0;
                self.rebuild(None);
            }
            KeyCode::Up => self.move_by(-1),
            KeyCode::Down => self.move_by(1),
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.filter.push(c);
                self.selected = 0;
                self.rebuild(None);
            }
            _ => return Flow::Idle,
        }
        Flow::Redraw
    }
}

/// Case-insensitive substring match of `needle` (already lowercase). An
/// ASCII needle is matched on the raw bytes without allocating, so typing
/// a filter in a huge folder stays fast.
fn matches(name: &[u8], needle: &str, ascii: bool) -> bool {
    if ascii {
        let n = needle.as_bytes();
        name.windows(n.len())
            .any(|w| w.iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b))
    } else {
        String::from_utf8_lossy(name)
            .to_lowercase()
            .contains(needle)
    }
}

/// Visible folders in the home folder (sorted by name), for the sidebar.
/// `shown` is reused when it already lists the home folder (no second
/// read). Tests never read the user's home.
fn home_places(shown: Option<&Listing>) -> Vec<PathBuf> {
    if cfg!(test) {
        return Vec::new();
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    if !home.is_absolute() {
        return Vec::new();
    }
    let read;
    let l = match shown {
        Some(l) if l.folders[0].path == home && l.sorting.order == Order::Name => l,
        _ => match Listing::open(&home, Sorting::default()) {
            Ok(l) => {
                read = l;
                &read
            }
            Err(_) => return Vec::new(),
        },
    };
    l.rows
        .iter()
        .filter(|r| r.entry.kind == Kind::Dir && !r.entry.hidden())
        .map(|r| home.join(OsStr::from_bytes(&r.entry.name)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    #[test]
    fn a_click_maps_to_the_row_drawn_there() {
        let area = Rect::new(10, 2, 40, 10);
        let hit = ListHit {
            area,
            len: 20,
            selected: 3,
            offset: 2,
            boxed: true,
        };
        // Rows 2, then 3 in a box of three lines, then 4, 5, ...
        let at = |y| hit.index_at(20, y);
        assert_eq!(
            (at(2), at(3), at(4), at(5), at(6)),
            (Some(2), Some(3), Some(3), Some(3), Some(4))
        );
        assert_eq!((at(11), at(12), at(1)), (Some(9), None, None));
        assert_eq!((hit.index_at(9, 2), hit.index_at(50, 2)), (None, None));
        assert_eq!(hit.index_at(u16::MAX, u16::MAX), None);
        // Fewer rows than lines; small (no box).
        let short = ListHit { len: 4, ..hit };
        assert_eq!(
            (short.index_at(20, 5), short.index_at(20, 6)),
            (Some(3), None)
        );
        let small = ListHit {
            area: Rect::new(0, 0, 10, 4),
            len: 9,
            selected: 1,
            offset: 0,
            boxed: true,
        };
        assert_eq!(
            (small.index_at(0, 1), small.index_at(0, 2)),
            (Some(1), Some(2))
        );
        // Flat: one line per row, the selected one too.
        let flat = ListHit {
            boxed: false,
            ..hit
        };
        let at = |y| flat.index_at(20, y);
        assert_eq!(
            (at(2), at(3), at(4), at(11), at(12)),
            (Some(2), Some(3), Some(4), Some(11), None)
        );
        let side = SideHit {
            area: Rect::new(0, 1, 22, 20),
            lines: vec![(2, Side::Place(0)), (5, Side::Trash)],
            keys: Vec::new(),
        };
        assert_eq!(
            (side.at(3, 3), side.at(3, 6), side.at(3, 4), side.at(30, 3)),
            (Some(Side::Place(0)), Some(Side::Trash), None, None)
        );
    }

    #[test]
    fn clicks_select_double_clicks_open_and_never_act_elsewhere() {
        let t = TestDir::new();
        t.write("top/a.txt", b"x");
        t.write("top/b-dir/inner.txt", b"x");
        t.write("top/c.txt", b"x");
        let mut f = Files::new(&t.path("top"), Sorting::default(), false);
        let names = |f: &Files| f.listing.as_ref().unwrap().rows.len();
        assert_eq!(names(&f), 3);
        let hit = ListHit {
            area: Rect::new(0, 0, 60, 5),
            len: 3,
            selected: 0,
            offset: 0,
            boxed: false,
        };
        f.hits = Hits {
            bar: Vec::new(),
            valid: true,
            list: Some(hit),
            side: Some(SideHit {
                area: Rect::new(70, 0, 20, 5),
                lines: vec![(1, Side::Trash), (2, Side::Settings)],
                keys: Vec::new(),
            }),
        };
        let t0 = Instant::now();
        // Not drawn since the last change: ignored.
        f.hits.valid = false;
        assert_eq!(f.click(1, 1, t0), Flow::Idle);
        f.hits.valid = true;
        assert_eq!(f.click(1, 1, t0), Flow::Redraw);
        assert_eq!(f.selected, 1);
        // Too slow for a double click: only selected again.
        assert_eq!(f.click(1, 1, t0 + DOUBLE_CLICK * 2), Flow::Idle);
        // Twice in time on the folder: it opens (like Enter).
        let t1 = t0 + DOUBLE_CLICK * 3;
        f.click(1, 1, t1);
        assert_eq!(f.click(1, 1, t1 + Duration::from_millis(100)), Flow::Redraw);
        assert_eq!(f.path, t.path("top/b-dir"));
        // Outside every row and line: nothing.
        assert_eq!(f.click(65, 1, t1), Flow::Idle);
        // The sidebar leads to the views; a double click there never acts.
        assert_eq!(f.click(75, 1, t1), Flow::OpenTrash);
        assert_eq!(f.click(75, 2, t1), Flow::OpenSettings);
        // The wheel moves three rows.
        f.go(&t.path("top"), None);
        assert_eq!(f.wheel(1), Flow::Redraw);
        assert_eq!(f.selected, 2);
        assert_eq!(f.wheel(-1), Flow::Redraw);
        assert_eq!(f.selected, 0);
    }

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    /// Files in `dir` with valid hits for a list of `len` rows at 0,0.
    fn drawn(dir: &Path, len: usize) -> Files {
        let mut f = Files::new(dir, Sorting::default(), false);
        f.hits = Hits {
            bar: Vec::new(),
            valid: true,
            list: Some(ListHit {
                area: Rect::new(0, 0, 40, 10),
                len,
                selected: 0,
                offset: 0,
                boxed: false,
            }),
            side: None,
        };
        f
    }

    #[test]
    fn every_menu_line_does_exactly_what_its_key_does() {
        let t = TestDir::new();
        t.write("root/a dir/x.txt", b"x");
        t.write("root/b.txt", b"b");
        let root = t.path("root");
        let state = |f: &Files| {
            (
                f.message.clone(),
                f.marked(),
                f.show_hidden,
                f.prompt.is_some(),
                f.clip.as_ref().map(|c| c.items.len()),
                f.selected,
            )
        };
        // Row 0 is the folder, row 1 the file (never Enter on a file here:
        // that would start xdg-open).
        for row in [0u16, 1] {
            let lines = {
                let mut f = drawn(&root, 2);
                assert_eq!(f.right_click(5, row), Flow::Redraw);
                f.menu.unwrap().items
            };
            assert_eq!(lines.iter().any(|i| i.label == "Pin"), row == 0);
            for (n, item) in lines.iter().enumerate() {
                let code = match item.act {
                    menu::Act::Key(c) => KeyCode::Char(c),
                    menu::Act::Enter if row == 0 => KeyCode::Enter,
                    _ => continue,
                };
                let mut by_menu = drawn(&root, 2);
                by_menu.right_click(5, row);
                by_menu.menu.as_mut().unwrap().selected = n;
                let got = by_menu.choose();
                let mut by_key = drawn(&root, 2);
                by_key.select(usize::from(row));
                let want = by_key.key(key(code));
                let want = if want == Flow::Idle {
                    Flow::Redraw
                } else {
                    want
                };
                assert_eq!(got, want, "{}", item.label);
                assert_eq!(state(&by_menu), state(&by_key), "{}", item.label);
                assert!(by_menu.menu.is_none(), "{}", item.label);
            }
        }
        // The empty space: the folder shown, never the selected row.
        let mut f = drawn(&root, 2);
        f.select(0);
        assert_eq!(f.right_click(5, 7), Flow::Redraw);
        let m = f.menu.clone().unwrap();
        let at = |label: &str| m.items.iter().position(|i| i.label == label).unwrap();
        assert!(!m.items[at("Paste")].on, "nothing on the clipboard");
        f.menu.as_mut().unwrap().selected = at("Open terminal here");
        assert_eq!(f.choose(), Flow::Terminal(root.clone(), root.clone()));
        f.right_click(5, 7);
        f.menu.as_mut().unwrap().selected = at("Properties");
        assert_eq!(f.choose(), Flow::Props(root.clone()));
        f.right_click(5, 7);
        f.menu.as_mut().unwrap().selected = at("New folder");
        f.choose();
        assert!(f.prompt.is_some(), "the n prompt");
        // A dim line does nothing; keys other than the menu's do nothing.
        let mut f = drawn(&root, 2);
        f.right_click(5, 7);
        f.menu.as_mut().unwrap().selected = at("Paste");
        assert_eq!(f.choose(), Flow::Redraw);
        assert!(f.message.is_none());
        f.right_click(5, 7);
        assert_eq!(f.key(key(KeyCode::Char('d'))), Flow::Idle);
        assert_eq!(f.key(key(KeyCode::Char('D'))), Flow::Idle);
        assert!(f.menu.is_some());
        assert_eq!(f.key(key(KeyCode::Esc)), Flow::Redraw);
        assert!(f.menu.is_none());
        // Not outside the list, not without a frame, not in settings.
        let mut f = drawn(&root, 2);
        assert_eq!(f.right_click(50, 1), Flow::Idle);
        f.hits.valid = false;
        assert_eq!(f.right_click(5, 1), Flow::Idle);
        assert!(f.menu.is_none());
    }

    fn names(f: &Files) -> Vec<String> {
        let l = f.listing.as_ref().unwrap();
        f.view
            .iter()
            .map(|&i| {
                let r = &l.rows[i as usize];
                let n = String::from_utf8_lossy(&r.entry.name);
                format!("{}{n}", "  ".repeat(r.depth.into()))
            })
            .collect()
    }

    fn sample() -> (TestDir, Files) {
        let t = TestDir::new();
        t.write("root/a/one", b"");
        t.write("root/a/.secret/x", b"");
        t.write("root/b.txt", b"");
        t.write("root/.hidden", b"");
        let f = Files::new(&t.path("root"), Sorting::default(), true);
        (t, f)
    }

    /// A recent files view of `rels` (newest first) read from a test file.
    fn recents(t: &TestDir, rels: &[&str]) -> RecentsView {
        let marks: String = rels
            .iter()
            .enumerate()
            .map(|(i, rel)| {
                format!(
                    "<bookmark href=\"file://{}\" modified=\"2026-12-{:02}T10:00:00Z\"/>\n",
                    t.path(rel).display(),
                    28 - i
                )
            })
            .collect();
        t.write(
            "data/recently-used.xbel",
            format!("<xbel>{marks}</xbel>").as_bytes(),
        );
        let mut v = RecentsView::open(Some(t.path("data/recently-used.xbel")));
        crate::files::views::recents::tests::wait(&mut v);
        v
    }

    #[test]
    fn recents_show_files_in_their_folder_and_never_act() {
        use std::os::unix::fs::PermissionsExt;
        let t = TestDir::new();
        t.write("root/sub/doc.txt", b"d");
        t.write("root/sub/.dot", b"x");
        t.write("root/run.sh", b"#!/bin/sh\n");
        std::fs::set_permissions(
            t.path("root/run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        t.write("root/app.desktop", b"[Desktop Entry]\n");
        let mut f = Files::new(&t.path("root"), Sorting::default(), false);
        assert_eq!(f.key(key(KeyCode::Char('H'))), Flow::OpenRecents);
        let rels = [
            "root/sub/doc.txt",
            "root/sub",
            "root/sub/.dot",
            "root/run.sh",
            "root/app.desktop",
            "root/gone.txt",
        ];
        let at = |f: &mut Files, i: usize| {
            f.recents = Some(recents(&t, &rels));
            f.recents.as_mut().unwrap().selected = i;
        };
        // Actions are not for this list: nothing changes.
        at(&mut f, 0);
        for c in ['d', 'D', 'm', 'c', 'r', ' '] {
            assert_eq!(f.key(key(KeyCode::Char(c))), Flow::Redraw);
            assert!(
                f.message
                    .as_deref()
                    .unwrap()
                    .starts_with("Not in this list")
            );
        }
        assert!(t.path("root/sub/doc.txt").exists());
        // Programs and launchers are never started.
        for i in [3, 4] {
            at(&mut f, i);
            f.key(key(KeyCode::Char('o')));
            let m = f.message.clone().unwrap();
            assert!(m.contains("never started"), "{m}");
        }
        // Gone: Enter and o say so, the view stays.
        at(&mut f, 5);
        for c in [KeyCode::Enter, KeyCode::Char('o')] {
            f.key(key(c));
            assert!(f.message.as_deref().unwrap().starts_with("No longer there"));
            assert!(f.recents.is_some());
        }
        // Enter: a file is shown selected in its folder; a folder opens.
        at(&mut f, 0);
        f.key(key(KeyCode::Enter));
        assert!(f.recents.is_none());
        assert_eq!(f.path, t.path("root/sub"));
        assert_eq!(f.selected_path(), Some(t.path("root/sub/doc.txt")));
        at(&mut f, 1);
        f.key(key(KeyCode::Enter));
        assert_eq!(
            (f.path.clone(), f.recents.is_none()),
            (t.path("root/sub"), true)
        );
        // Hidden while hidden files are off: say how to see it.
        at(&mut f, 2);
        f.key(key(KeyCode::Enter));
        assert!(f.message.as_deref().unwrap().contains("hidden"));
        // H and Esc close; T goes to the trash view.
        for c in [KeyCode::Char('H'), KeyCode::Esc] {
            at(&mut f, 0);
            assert_eq!(f.key(key(c)), Flow::Redraw);
            assert!(f.recents.is_none());
        }
        at(&mut f, 0);
        assert_eq!(f.key(key(KeyCode::Char('T'))), Flow::OpenTrash);
    }

    #[test]
    fn pinned_list_goes_to_folders_and_p_asks_to_pin() {
        let t = TestDir::new();
        t.write("root/sub dir/x.txt", b"");
        t.write("root/file.txt", b"");
        let mut f = Files::new(&t.path("root"), Sorting::default(), false);
        // P: the selected folder, else the folder shown.
        f.selected = 1; // "sub dir" (name order: file.txt, sub dir)
        assert_eq!(
            f.key(key(KeyCode::Char('P'))),
            Flow::Pin(t.path("root/sub dir"))
        );
        f.selected = 0;
        assert_eq!(f.key(key(KeyCode::Char('P'))), Flow::Pin(t.path("root")));
        // ': the list; Enter goes there, a gone pin says so.
        f.pins = Pins::new(vec![t.path("root/sub dir"), t.path("gone")]);
        f.pins.rows[1].here = Here::Gone;
        assert_eq!(f.key(key(KeyCode::Char('\''))), Flow::Redraw);
        assert!(f.pinned.is_some());
        f.key(key(KeyCode::Char('j')));
        f.key(key(KeyCode::Enter));
        assert!(f.message.as_deref().unwrap().starts_with("No longer there"));
        assert_eq!(f.key(key(KeyCode::Char('P'))), Flow::Pin(t.path("gone")));
        f.key(key(KeyCode::Char('d')));
        assert!(
            f.message
                .as_deref()
                .unwrap()
                .starts_with("Not in this list")
        );
        f.key(key(KeyCode::Char('k')));
        f.key(key(KeyCode::Enter));
        assert!(f.pinned.is_none());
        assert_eq!(f.path, t.path("root/sub dir"));
        // ' from the other views, and back.
        f.key(key(KeyCode::Char('\'')));
        assert_eq!(f.key(key(KeyCode::Char('T'))), Flow::OpenTrash);
        f.key(key(KeyCode::Char('\'')));
        assert!(f.pinned.is_none());
    }

    #[test]
    fn devices_list_goes_to_disks_and_changes_nothing() {
        let t = TestDir::new();
        t.write("root/x.txt", b"");
        t.write("disk/inside.txt", b"");
        let mut f = Files::new(&t.path("root"), Sorting::default(), false);
        let disk = |mount: PathBuf, free| crate::core::mounts::Disk {
            name: "sdb1".to_owned(),
            mount_point: mount,
            fstype: "ext4".to_owned(),
            total: 2 * free,
            used: free,
            free,
        };
        f.devices.list = vec![disk(t.path("root"), 10), disk(t.path("disk"), 20)];
        assert_eq!(f.key(key(KeyCode::Char('V'))), Flow::Redraw);
        assert!(f.devices_view.is_some() && f.in_view());
        for c in ['d', 'm', 'P', ' '] {
            f.key(key(KeyCode::Char(c)));
            assert!(
                f.message
                    .as_deref()
                    .unwrap()
                    .starts_with("Not in this list")
            );
        }
        assert!(t.path("disk/inside.txt").exists());
        f.key(key(KeyCode::Char('j')));
        f.key(key(KeyCode::Enter));
        assert!(f.devices_view.is_none() && !f.in_view());
        assert_eq!(f.path, t.path("disk"));
        // V from the other views and back; T and H go through the app.
        f.key(key(KeyCode::Char('\'')));
        f.key(key(KeyCode::Char('V')));
        assert!(f.pinned.is_none() && f.devices_view.is_some());
        assert_eq!(f.key(key(KeyCode::Char('T'))), Flow::OpenTrash);
        f.key(key(KeyCode::Char('\'')));
        assert!(f.devices_view.is_none() && f.pinned.is_some());
        f.key(key(KeyCode::Char('\'')));
        f.key(key(KeyCode::Char('V')));
        f.key(key(KeyCode::Char('V')));
        assert!(!f.in_view());
    }

    #[test]
    fn arrows_open_close_and_go_up() {
        let (t, mut f) = sample();
        assert_eq!(names(&f), [".hidden", "a", "b.txt"]);
        f.key(key(KeyCode::Down));
        assert_eq!(f.key(key(KeyCode::Right)), Flow::Redraw);
        assert_eq!(names(&f), [".hidden", "a", "  .secret", "  one", "b.txt"]);
        f.key(key(KeyCode::Right)); // into the open folder
        f.key(key(KeyCode::Down));
        assert_eq!(f.selected_path(), Some(t.path("root/a/one")));
        f.key(key(KeyCode::Left)); // to the folder holding it
        assert_eq!(f.selected_path(), Some(t.path("root/a")));
        f.key(key(KeyCode::Left)); // close it
        assert_eq!(names(&f), [".hidden", "a", "b.txt"]);
        f.key(key(KeyCode::Left)); // up one folder, cursor on `root`
        assert_eq!(f.path, t.path(""));
        assert_eq!(f.selected_path(), Some(t.path("root")));
        f.key(key(KeyCode::Enter));
        assert_eq!(f.path, t.path("root"));
        f.key(key(KeyCode::Backspace));
        assert_eq!(f.path, t.path(""));
    }

    #[test]
    fn hidden_filter_and_sort() {
        let (_t, mut f) = sample();
        f.key(key(KeyCode::Down));
        f.key(key(KeyCode::Right));
        f.key(key(KeyCode::Char('.')));
        assert_eq!(names(&f), ["a", "  one", "b.txt"], "hidden subtree too");
        f.key(key(KeyCode::Char('/')));
        for c in "ON".chars() {
            f.key(key(KeyCode::Char(c)));
        }
        assert_eq!(names(&f), ["  one"]);
        f.key(key(KeyCode::Esc));
        assert_eq!(names(&f).len(), 3);
        f.key(key(KeyCode::Char('S')));
        assert_eq!(names(&f), ["b.txt", "a", "  one"]);
        f.key(key(KeyCode::Char('s')));
        assert_eq!(f.sorting.order, crate::files::tree::Order::Size);
        assert_eq!(f.key(key(KeyCode::Tab)), Flow::Storage);
        assert_eq!(
            f.key(key(KeyCode::Char('A'))),
            Flow::Analyze(f.path.clone())
        );
        assert_eq!(f.key(key(KeyCode::Char('q'))), Flow::Quit);
    }

    #[test]
    fn digits_jump_to_home_folders_and_b_hides_the_sidebar() {
        let (t, mut f) = sample();
        f.places = vec![t.path("root/a"), t.path("root")];
        f.key(key(KeyCode::Char('1')));
        assert_eq!(f.path, t.path("root/a"));
        f.key(key(KeyCode::Char('2')));
        assert_eq!(f.path, t.path("root"));
        assert_eq!(f.key(key(KeyCode::Char('9'))), Flow::Idle, "no 9th place");
        assert!(f.sidebar_shown());
        f.key(key(KeyCode::Char('b')));
        assert!(!f.sidebar_shown());
    }

    #[test]
    fn the_sidebar_follows_the_screen_and_b_wins_until_it_changes_class() {
        let (_t, mut f) = sample();
        // auto: wide and tall shows it, narrow or low hides it.
        for (w, h, shown) in [
            (110, 30, true),
            (80, 16, true),
            (79, 30, false),
            (110, 15, false),
        ] {
            f.screen_size(w, h);
            assert_eq!(f.sidebar_shown(), shown, "{w}x{h}");
        }
        // b on a narrow screen shows it, also after a resize within narrow.
        f.screen_size(60, 20);
        f.key(key(KeyCode::Char('b')));
        assert!(f.sidebar_shown());
        f.screen_size(70, 24);
        assert!(f.sidebar_shown(), "still narrow: b holds");
        // Wide again: auto decides (shown), then narrow: hidden.
        f.screen_size(110, 30);
        assert!(f.sidebar_shown() && f.sidebar_set.is_none());
        f.key(key(KeyCode::Char('b')));
        assert!(!f.sidebar_shown());
        f.screen_size(60, 20);
        f.screen_size(110, 30);
        assert!(f.sidebar_shown(), "b ended at the change to narrow");
        // on / off: the size does not matter, b holds for the session.
        f.sidebar = SidebarMode::On;
        f.sidebar_set = None;
        f.screen_size(50, 12);
        assert!(f.sidebar_shown());
        f.sidebar = SidebarMode::Off;
        f.screen_size(200, 50);
        assert!(!f.sidebar_shown());
        f.key(key(KeyCode::Char('b')));
        f.screen_size(60, 20);
        f.screen_size(200, 50);
        assert!(f.sidebar_shown(), "off + b: shown for the session");
    }

    #[test]
    fn esc_clears_the_filter_then_the_marks_and_never_quits() {
        let t = TestDir::new();
        t.write("top/a.txt", b"x");
        t.write("top/b.txt", b"x");
        let mut f = Files::new(&t.path("top"), Sorting::default(), false);
        // Nothing to clear: nothing happens, the program goes on.
        assert_eq!(f.key(key(KeyCode::Esc)), Flow::Idle);
        // A message: only that goes.
        f.message = Some("note".to_owned());
        assert_eq!(f.key(key(KeyCode::Esc)), Flow::Redraw);
        assert!(f.message.is_none());
        // A filter goes first, the marks stay.
        f.key(key(KeyCode::Char(' ')));
        f.key(key(KeyCode::Char('/')));
        f.key(key(KeyCode::Char('b')));
        f.key(key(KeyCode::Enter));
        assert_eq!((f.filter.as_str(), f.view.len(), f.marked()), ("b", 1, 1));
        assert_eq!(f.key(key(KeyCode::Esc)), Flow::Redraw);
        assert_eq!((f.filter.as_str(), f.view.len(), f.marked()), ("", 2, 1));
        // Then the marks (also those out of view), then nothing.
        assert_eq!(f.key(key(KeyCode::Esc)), Flow::Redraw);
        assert_eq!(f.marked(), 0);
        for _ in 0..3 {
            assert_eq!(f.key(key(KeyCode::Esc)), Flow::Idle);
        }
        // q still quits.
        assert_eq!(f.key(key(KeyCode::Char('q'))), Flow::Quit);
    }

    #[test]
    fn a_click_on_a_bar_hint_is_its_key_and_d_e_and_pairs_are_never_clicked() {
        let t = TestDir::new();
        t.write("top/a.txt", b"x");
        let mut f = Files::new(&t.path("top"), Sorting::default(), false);
        let hint = |x: std::ops::Range<u16>, key: &str| BarHit {
            y: 9,
            x,
            key: key.to_owned(),
        };
        f.hits = Hits {
            valid: true,
            bar: vec![
                hint(10..16, "?"),
                hint(20..30, "Tab"),
                hint(30..40, ","),
                hint(40..50, "D"),
                hint(50..60, "C  M"),
                hint(60..66, "q"),
            ],
            ..Hits::default()
        };
        let now = Instant::now();
        assert_eq!(f.click(12, 9, now), Flow::Help);
        assert_eq!(f.click(25, 9, now), Flow::Storage);
        assert_eq!(f.click(35, 9, now), Flow::OpenSettings);
        assert_eq!(f.click(45, 9, now), Flow::Idle, "D is never clicked");
        assert_eq!(f.click(55, 9, now), Flow::Idle, "two keys in one");
        assert_eq!(f.click(25, 8, now), Flow::Idle, "another row");
        assert_eq!(f.click(16, 9, now), Flow::Idle, "between two hints");
        assert_eq!(f.click(60, 9, now), Flow::Quit);
        assert_eq!(bar_key("E"), None);
        assert_eq!(bar_key("→"), Some(key(KeyCode::Right)));
        assert_eq!(bar_key("Space"), Some(key(KeyCode::Char(' '))));
        // Not drawn since the last change: ignored.
        f.hits.valid = false;
        assert_eq!(f.click(12, 9, now), Flow::Idle);
    }

    #[test]
    fn filter_matches_ignoring_case() {
        assert!(matches(b"Report.PDF", "pdf", true));
        assert!(matches(b"bad\xffname", "name", true));
        assert!(!matches(b"ab", "abc", true));
        assert!(matches("Ärger.txt".as_bytes(), "ärg", false));
        assert!(!matches(b"plain", "ä", false));
    }

    #[test]
    fn background_sort_keeps_the_cursor_on_its_entry() {
        let t = TestDir::new();
        std::fs::create_dir(t.path("root")).unwrap();
        for i in 0..12_000 {
            std::fs::write(t.path(&format!("root/f{i:05}")), vec![b'x'; i % 50]).unwrap();
        }
        let mut f = Files::new(&t.path("root"), Sorting::default(), true);
        f.key(key(KeyCode::Char('j')));
        assert_eq!(f.selected_path(), Some(t.path("root/f00001")));
        f.key(key(KeyCode::Char('s'))); // size: in the background
        assert!(f.busy());
        assert_eq!(
            f.sorting.order,
            crate::files::tree::Order::Size,
            "shown at once"
        );
        f.key(key(KeyCode::Char('j'))); // keys keep working meanwhile
        assert_eq!(f.selected_path(), Some(t.path("root/f00002")));
        let start = std::time::Instant::now();
        while !f.tick() {
            assert!(start.elapsed().as_secs() < 30, "sort never finished");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!f.busy());
        assert_eq!(f.selected_path(), Some(t.path("root/f00002")), "same entry");
        let l = f.listing.as_ref().unwrap();
        assert_eq!(&*l.rows[0].entry.name, b"f00049", "largest first");
    }

    #[test]
    fn marks_choose_what_d_acts_on() {
        let (t, mut f) = sample();
        // Nothing marked: the selected entry.
        f.key(key(KeyCode::Down)); // a
        let items = f.action_items();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path, t.path("root/a"));
        assert_eq!(f.key(key(KeyCode::Char('d'))), Flow::Act(Action::Trash));
        assert_eq!(f.key(key(KeyCode::Char('D'))), Flow::Act(Action::Delete));
        // A mark inside a marked folder goes with the folder.
        f.key(key(KeyCode::Right)); // open a: .secret, one
        f.key(key(KeyCode::Char(' '))); // mark a, cursor to .secret
        f.key(key(KeyCode::Down));
        f.key(key(KeyCode::Char(' '))); // mark a/one
        f.key(key(KeyCode::Char(' '))); // mark b.txt
        assert_eq!(f.marked(), 3);
        let paths: Vec<PathBuf> = f.action_items().into_iter().map(|i| i.path).collect();
        assert_eq!(paths, [t.path("root/a"), t.path("root/b.txt")]);
        // `i` inverts the shown entries, `a` marks them all.
        f.key(key(KeyCode::Char('i')));
        assert_eq!(f.marked(), 2, "now .hidden and .secret");
        f.key(key(KeyCode::Char('a')));
        assert_eq!(f.marked(), f.view.len());
    }

    #[test]
    fn removed_entries_leave_the_list_and_the_cursor_stays_close() {
        let (t, mut f) = sample();
        f.key(key(KeyCode::Down));
        f.key(key(KeyCode::Right)); // a open
        f.key(key(KeyCode::Char('G'))); // b.txt
        assert_eq!(f.selected_path(), Some(t.path("root/b.txt")));
        f.removed(&[t.path("root/a"), t.path("root/.hidden")]);
        assert_eq!(f.view.len(), 1);
        assert_eq!(f.selected_path(), Some(t.path("root/b.txt")));
        f.removed(&[t.path("root/b.txt")]);
        assert!(f.view.is_empty());
        assert_eq!(f.selected_path(), None);
    }

    fn typed(f: &mut Files, text: &str) {
        for c in text.chars() {
            f.key(key(KeyCode::Char(c)));
        }
    }

    /// The hits once settled, in path order (the index ranks them).
    fn found(f: &mut Files) -> Vec<String> {
        crate::files::views::find::tests::settle(f.find.as_mut().expect("find view"));
        f.poll_find();
        let v = f.find.as_ref().unwrap();
        let mut rows: Vec<String> = v
            .rows
            .iter()
            .map(|h| {
                h.path
                    .strip_prefix(&v.base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        rows.sort();
        rows
    }

    /// The find view's cursor on the hit at `rel` (below the base).
    fn select_hit(f: &mut Files, rel: &str) {
        let v = f.find.as_mut().unwrap();
        v.selected = v
            .rows
            .iter()
            .position(|r| r.path == v.base.join(rel))
            .unwrap();
    }

    #[test]
    fn f_finds_below_the_folder_and_enter_shows_the_hit_in_its_folder() {
        let (t, mut f) = sample();
        // Esc closes the field and the view; Enter with no hits stays.
        assert_eq!(f.key(key(KeyCode::Char('f'))), Flow::Redraw);
        assert!(f.find.as_ref().is_some_and(|v| v.typing));
        assert_eq!(f.key(key(KeyCode::Esc)), Flow::Redraw);
        assert!(f.find.is_none());
        f.key(key(KeyCode::Char('f')));
        assert_eq!(f.key(key(KeyCode::Enter)), Flow::Idle);
        // Hidden entries are shown here (`sample`), so they are searched.
        typed(&mut f, "*e*");
        assert_eq!(found(&mut f), [".hidden", "a/.secret", "a/one"]);
        // The typed letters were text, not commands.
        assert!(f.clip.is_none() && f.find.as_ref().unwrap().text == "*e*");
        f.key(key(KeyCode::Enter));
        assert!(!f.find.as_ref().unwrap().typing);
        select_hit(&mut f, ".hidden");
        // Nothing here changes a file.
        for c in ['d', 'D', 'm', 'c', 'r', 'n', ' ', 't'] {
            assert_eq!(f.key(key(KeyCode::Char(c))), Flow::Redraw);
            assert!(
                f.message
                    .as_deref()
                    .unwrap()
                    .starts_with("Not in this list")
            );
        }
        // C / M put the hit on the clipboard; v pastes only in a folder.
        assert_eq!(f.key(key(KeyCode::Char('M'))), Flow::Redraw);
        let clip = f.clip.as_ref().unwrap();
        assert_eq!((clip.action, clip.items.len()), (Action::Move, 1));
        assert_eq!(clip.items[0].0, t.path("root/.hidden"));
        let m = f.message.clone().unwrap();
        assert_eq!(
            m,
            "Clipboard: 1 item to move · Esc, then v pastes into a folder"
        );
        assert_eq!(f.key(key(KeyCode::Char('v'))), Flow::Redraw);
        assert!(
            f.message
                .as_deref()
                .unwrap()
                .starts_with("v pastes into a folder")
        );
        // `f` again: the same text to change.
        f.key(key(KeyCode::Char('f')));
        let v = f.find.as_ref().unwrap();
        assert!(v.typing && v.text == "*e*");
        f.key(key(KeyCode::Backspace));
        f.key(key(KeyCode::Backspace));
        typed(&mut f, "ne");
        assert_eq!(found(&mut f), ["a/one"]);
        f.key(key(KeyCode::Enter));
        assert_eq!(f.key(key(KeyCode::Enter)), Flow::Redraw);
        assert!(f.find.is_none());
        assert_eq!(f.path, t.path("root/a"));
        assert_eq!(f.selected_path(), Some(t.path("root/a/one")));
        // A hit that is gone by now (the kept index still has it).
        f.go(&t.path("root"), None);
        assert!(f.names.is_some());
        typed(&mut f, "fb.txt");
        assert_eq!(found(&mut f), ["b.txt"]);
        std::fs::remove_file(t.path("root/b.txt")).unwrap();
        f.key(key(KeyCode::Enter));
        f.key(key(KeyCode::Enter));
        assert!(f.message.as_deref().unwrap().starts_with("No longer there"));
        // Esc in the list goes back, with the search stopped.
        typed(&mut f, "fone");
        f.key(key(KeyCode::Enter));
        assert!(f.in_view());
        f.key(key(KeyCode::Esc));
        assert!(f.find.is_none() && !f.in_view());
    }

    #[test]
    fn find_indexes_again_on_f5_and_when_this_program_changed_files() {
        let (t, mut f) = sample();
        f.key(key(KeyCode::Char('f')));
        typed(&mut f, "one");
        assert_eq!(found(&mut f), ["a/one"]);
        // A new file: only a new index finds it.
        t.write("root/a/one-more", b"");
        f.key(key(KeyCode::Down));
        assert_eq!(f.key(key(KeyCode::Char('F'))), Flow::Redraw);
        assert!(f.find.as_ref().unwrap().updating());
        assert_eq!(found(&mut f), ["a/one", "a/one-more"]);
        // A change logged by this program: the next `f` builds again, and
        // searches the old index meanwhile.
        f.key(key(KeyCode::Esc));
        let log = crate::core::log::Log::open(&t.path("log"), false).unwrap();
        let _ = log
            .plan_edit(crate::core::log::Edit::NewFile, &t.path("root/x"), None)
            .unwrap();
        f.key(key(KeyCode::Char('f')));
        let v = f.find.as_ref().unwrap();
        assert!(v.updating() || v.indexing().is_some());
    }

    #[test]
    fn copy_and_move_keys_and_arrivals_in_shown_folders() {
        let (t, mut f) = sample();
        assert_eq!(f.key(key(KeyCode::Char('c'))), Flow::Act(Action::Copy));
        assert_eq!(f.key(key(KeyCode::Char('m'))), Flow::Act(Action::Move));
        f.key(key(KeyCode::Down)); // a
        f.key(key(KeyCode::Right)); // open a
        let before = f.selected_path();
        std::fs::write(t.path("root/a/new.txt"), b"").unwrap();
        std::fs::create_dir(t.path("root/zz")).unwrap();
        f.arrived(&[
            t.path("root/a/new.txt"),
            t.path("root/zz"),
            t.path("root/a/missing"),          // gone again: ignored
            t.path("elsewhere/not-shown.txt"), // folder not shown: ignored
        ]);
        let l = f.listing.as_ref().unwrap();
        let shown: Vec<PathBuf> = f.view.iter().map(|&i| l.path(i as usize)).collect();
        assert!(shown.contains(&t.path("root/a/new.txt")));
        assert!(shown.contains(&t.path("root/zz")));
        assert!(!shown.iter().any(|p| p.ends_with("missing")));
        assert_eq!(f.selected_path(), before, "the cursor stays on its entry");
        // Into a closed folder in the list: that folder counts again.
        let l = f.listing.as_mut().unwrap();
        let zz = (0..l.rows.len())
            .find(|&i| l.path(i) == t.path("root/zz"))
            .unwrap();
        l.rows[zz].counted = true;
        std::fs::write(t.path("root/zz/inner.txt"), b"").unwrap();
        f.arrived(&[t.path("root/zz/inner.txt")]);
        let l = f.listing.as_ref().unwrap();
        assert!(!l.rows[zz].counted);
        assert!(!(0..l.rows.len()).any(|i| l.path(i).ends_with("inner.txt")));
        // Out of it again (moved away, trashed): counts again too.
        f.listing.as_mut().unwrap().rows[zz].counted = true;
        f.removed(&[t.path("root/zz/inner.txt")]);
        assert!(!f.listing.as_ref().unwrap().rows[zz].counted);
    }

    #[test]
    fn the_name_prompt_checks_names_and_cancels() {
        let (t, mut f) = sample();
        f.key(key(KeyCode::Down)); // a
        f.key(key(KeyCode::Char('r')));
        let p = f.prompt.as_ref().unwrap();
        assert_eq!((p.kind, p.text.as_str()), (EditKind::Rename, "a"));
        assert_eq!(p.dir, t.path("root"));
        // While typing, keys go to the prompt (not `q`, not `d`).
        typed(&mut f, "qd/");
        assert_eq!(f.prompt.as_ref().unwrap().text, "aqd/");
        assert_eq!(f.key(key(KeyCode::Enter)), Flow::Redraw);
        let err = f.prompt.as_ref().unwrap().error.clone().unwrap();
        assert!(err.contains('/'), "{err}");
        f.key(key(KeyCode::Backspace));
        let Flow::Edit(req) = f.key(key(KeyCode::Enter)) else {
            panic!("expected an edit");
        };
        assert_eq!(req.new, "aqd");
        assert_eq!(req.old.as_deref(), Some(&b"a"[..]));
        assert!(f.prompt.is_none());
        // Esc cancels; n starts empty in the folder of the selected row.
        f.key(key(KeyCode::Right)); // open a
        f.key(key(KeyCode::Down)); // a/.secret
        f.key(key(KeyCode::Char('n')));
        let p = f.prompt.as_ref().unwrap();
        assert_eq!((p.kind, p.text.as_str()), (EditKind::NewFolder, ""));
        assert_eq!(p.dir, t.path("root/a"));
        f.key(key(KeyCode::Esc));
        assert!(f.prompt.is_none());
        assert_eq!(f.message.as_deref(), Some("Cancelled: nothing was done."));
    }

    #[test]
    fn edits_update_the_list_and_select_the_entry() {
        let (t, mut f) = sample();
        f.key(key(KeyCode::Down)); // a
        f.key(key(KeyCode::Right)); // open a
        f.key(key(KeyCode::Char('N')));
        typed(&mut f, "new.txt");
        let Flow::Edit(req) = f.key(key(KeyCode::Enter)) else {
            panic!("expected an edit");
        };
        assert_eq!(req.dir, t.path("root"), "the folder holding `a`");
        // An error reopens the prompt with the typed name.
        f.edited(
            req.clone(),
            Err("File not created: 'new.txt' already exists.".into()),
        );
        let p = f.prompt.clone().unwrap();
        assert_eq!(p.text, "new.txt");
        assert!(p.error.unwrap().contains("already exists"));
        f.prompt = None;
        std::fs::write(t.path("root/new.txt"), b"").unwrap();
        f.edited(req, Ok(Done::Done));
        assert_eq!(f.selected_path(), Some(t.path("root/new.txt")));
        assert_eq!(f.message.as_deref(), Some("Created file 'new.txt'"));
        // Rename `a` (open) to `zz`: its rows move along.
        f.key(key(KeyCode::Char('g')));
        f.key(key(KeyCode::Down));
        assert_eq!(f.selected_path(), Some(t.path("root/a")));
        f.key(key(KeyCode::Char('r')));
        f.key(key(KeyCode::Backspace));
        typed(&mut f, "zz");
        let Flow::Edit(req) = f.key(key(KeyCode::Enter)) else {
            panic!("expected an edit");
        };
        std::fs::rename(t.path("root/a"), t.path("root/zz")).unwrap();
        f.edited(req, Ok(Done::Done));
        assert_eq!(f.selected_path(), Some(t.path("root/zz")));
        let last = f.view.len() - 1;
        let l = f.listing.as_ref().unwrap();
        assert_eq!(l.path(f.view[last] as usize), t.path("root/zz/one"));
        // Dry run: only a message.
        f.edited(
            EditRequest {
                kind: EditKind::NewFolder,
                folder: 0,
                dir: t.path("root"),
                old: None,
                new: "x".into(),
            },
            Ok(Done::DryRun),
        );
        assert_eq!(
            f.message.as_deref(),
            Some("DRY-RUN: would create folder 'x'; nothing was changed")
        );
        assert!(
            !f.listing
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .any(|r| &*r.entry.name == b"x")
        );
    }

    #[test]
    fn unreadable_folder_shows_a_message() {
        let t = TestDir::new();
        let f = Files::new(&t.path("missing"), Sorting::default(), true);
        assert!(f.listing.is_none());
        assert!(f.message.as_deref().unwrap().starts_with("Cannot open"));
    }
}
