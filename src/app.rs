//! Application state and key handling (no drawing).

use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use crate::core::config::{Config, Setting};
use crate::core::delete::{Since, Stamp};
use crate::core::log::Action;
use crate::core::mounts::{self, Disk};
use crate::core::safety::Guard;
use crate::files::views::settings::{SettingsView, Values};
use crate::files::{self, Files, tree::Sorting};
use crate::storage::actions::{self, Choice, Confirm, Dialog, Item, Picked, Running};
use crate::storage::browser::{Browser, ScanJob, SortKey};
use crate::storage::dupes::Dupes;
use crate::storage::largest::Largest;
use crate::storage::scan::{self, Options};
use crate::storage::suggest::{Fix, Suggest};

/// The start screen: one row per disk.
#[derive(Default)]
pub struct DiskList {
    pub disks: Vec<Disk>,
    pub selected: usize,
    /// Error to show in the status bar.
    pub message: Option<String>,
}

impl DiskList {
    pub fn load() -> Self {
        match mounts::read_mounts() {
            Ok(m) => DiskList {
                disks: mounts::disks(&m),
                ..DiskList::default()
            },
            Err(e) => DiskList {
                message: Some(format!("Cannot read the disks: {e}")),
                ..DiskList::default()
            },
        }
    }
}

/// Which of the two views is on screen (`Tab` switches).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Storage,
    Files,
}

/// Where the mouse can act outside the Files view's own places (see
/// [`files::Hits`]), as last drawn: the Storage list and bottom bar, and the
/// keys of a dialog. A click counts only against a frame drawn after the
/// last change.
#[derive(Debug, Default)]
pub struct Clicks {
    pub valid: bool,
    pub keys: Vec<files::BarHit>,
    pub list: crate::ui::RowHits,
    /// The last click on a row of the Storage list (for a double click).
    last: Option<(std::time::Instant, usize)>,
}

impl Clicks {
    fn key_at(&self, x: u16, y: u16) -> Option<&str> {
        self.keys
            .iter()
            .find(|b| b.y == y && b.x.contains(&x))
            .map(|b| b.key.as_str())
    }
}

pub struct App {
    pub screen: Screen,
    /// The view the running (or last) action was started from.
    action_view: Screen,
    /// The Files view, made the first time it is shown.
    pub files: Option<Files>,
    pub disks: DiskList,
    /// The directory browser; `None` shows the disk list.
    pub browser: Option<Browser>,
    /// The browser was opened from the disk list (q goes back to it).
    pub from_disks: bool,
    pub help: bool,
    /// `--dry-run`: destructive actions change nothing on disk.
    pub dry_run: bool,
    /// Confirmation or notice shown on top of everything.
    pub dialog: Option<Dialog>,
    /// A delete job in the background.
    pub running: Option<Running>,
    /// The last trash, rename or move from Files (`u`), this session only.
    pub undo: Option<crate::core::undo::Undo>,
    opts: Options,
    /// From the config file: how new folder lists start.
    sort: SortKey,
    show_hidden: bool,
    /// Files view: hidden entries shown (config `hidden`, default off).
    files_hidden: bool,
    dirs_first: bool,
    /// Pinned folders (config `pin`), also when Files is not open yet.
    pins: Vec<PathBuf>,
    /// Where `P` writes the pins (`None`: no place known; tests set it).
    pub config_file: Option<PathBuf>,
    /// `terminal = <program>` from the config file.
    pub terminal: Option<String>,
    /// The settings the Settings screen shows (as in the config file).
    values: Values,
    /// The mouse setting (config `mouse`). On: the terminal reports the
    /// mouse in Files and Storage (see `take_mouse_change`); off: nowhere.
    pub mouse: bool,
    /// `theme = system` in use: follows the desktop's colors.
    pub follow: Option<crate::core::system_theme::Follow>,
    /// Duplicate files found (`F`) while their list is not shown: after
    /// Enter (`F` shows it again) or while a trash question or job for
    /// marked copies runs.
    dupes: Option<Box<crate::storage::dupes::Dupes>>,
    /// Show the duplicates list again when the trash question or job ends.
    dupes_return: bool,
    /// What the terminal was last told (see [`App::take_mouse_change`]).
    mouse_sent: bool,
    /// Where the mouse can act (Storage, dialogs), as last drawn.
    pub clicks: Clicks,
    /// The terminal size (columns, rows), as last reported.
    size: (u16, u16),
    /// `history = on`: where the scan history lives (`None`: off, or no
    /// place for it).
    history_dir: Option<PathBuf>,
    /// The scan history being written (a line to show when done).
    history_job: Option<std::thread::JoinHandle<Option<String>>>,
}

/// What the event loop should do after a key.
#[derive(Debug, PartialEq, Eq)]
pub enum Flow {
    Redraw,
    Idle,
    Quit,
}

impl App {
    pub fn with_disks(opts: Options) -> Self {
        App {
            screen: Screen::Storage,
            action_view: Screen::Storage,
            files: None,
            disks: DiskList::load(),
            browser: None,
            from_disks: true,
            help: false,
            dry_run: false,
            undo: None,
            dialog: None,
            running: None,
            opts,
            sort: SortKey::default(),
            show_hidden: true,
            files_hidden: false,
            dirs_first: false,
            pins: Vec::new(),
            config_file: default_config_file(),
            terminal: None,
            values: Values::default(),
            mouse: true,
            follow: None,
            dupes: None,
            dupes_return: false,
            mouse_sent: false,
            clicks: Clicks::default(),
            size: (u16::MAX, u16::MAX),
            history_dir: None,
            history_job: None,
        }
    }

    pub fn with_browser(job: ScanJob, opts: Options) -> Self {
        App {
            screen: Screen::Storage,
            action_view: Screen::Storage,
            files: None,
            disks: DiskList::default(),
            browser: Some(Browser::new(job)),
            from_disks: false,
            help: false,
            dry_run: false,
            undo: None,
            dialog: None,
            running: None,
            opts,
            sort: SortKey::default(),
            show_hidden: true,
            files_hidden: false,
            dirs_first: false,
            pins: Vec::new(),
            config_file: default_config_file(),
            terminal: None,
            values: Values::default(),
            mouse: true,
            follow: None,
            dupes: None,
            dupes_return: false,
            mouse_sent: false,
            clicks: Clicks::default(),
            size: (u16::MAX, u16::MAX),
            history_dir: None,
            history_job: None,
        }
    }

    /// Apply the config file (sorting, hidden entries) and show its message.
    pub fn configure(&mut self, config: &Config, message: Option<String>) {
        crate::core::keys::set_current(config.keys.clone());
        self.sort = config.sort;
        self.show_hidden = config.show_hidden.unwrap_or(true);
        self.files_hidden = config.show_hidden.unwrap_or(false);
        self.dirs_first = config.dirs_first;
        self.terminal = config.terminal.clone();
        crate::core::desktop::set_opener(config.opener.clone());
        self.set_history(config.history);
        self.mouse = config.mouse;
        crate::core::prefs::set_current(config.prefs);
        self.values = Values {
            mouse: config.mouse,
            theme: config.theme,
            icons: config.icons,
            look: config.look,
            hidden: config.show_hidden,
            sort: config.sort,
            files_sort: config.files_sort,
            files_reverse: config.files_reverse,
            dirs_first: config.dirs_first,
            sidebar: config.sidebar,
            preview: config.preview,
            history: config.history,
            start_view: config.start_view,
            start: config.start.clone(),
            opener: config.opener.clone(),
            prefs: config.prefs,
        };
        self.set_pins(config.pins.clone());
        if let Some(b) = self.browser.as_mut() {
            b.sort = config.sort;
            b.show_hidden = self.show_hidden;
            b.refresh();
            b.message = message;
        } else {
            self.disks.message = message.or(self.disks.message.take());
        }
    }

    /// `history = on|off`: where the scan history lives, or nowhere.
    fn set_history(&mut self, on: bool) {
        self.history_dir = on
            .then(|| {
                crate::storage::history::default_dir(
                    std::env::var_os("XDG_CACHE_HOME"),
                    std::env::var_os("HOME"),
                )
            })
            .flatten();
    }

    /// A scan has ended: keep it in the scan history, in the background
    /// (not with `history = off` or `--dry-run`, which writes nothing).
    fn record_history(&mut self) {
        let Some(b) = self.browser.as_mut() else {
            return;
        };
        if b.history_done || b.job.running() {
            return;
        }
        b.history_done = true;
        let Some(dir) = self.history_dir.clone().filter(|_| !self.dry_run) else {
            return;
        };
        if self.history_job.is_some() {
            return;
        }
        let when = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        b.recorded_at = Some(when);
        let tree = Arc::clone(&b.job.tree);
        let opts = crate::storage::history::opts_bits(b.job.opts);
        self.history_job = Some(std::thread::spawn(move || {
            crate::storage::history::record(&dir, &tree, opts, when)
        }));
    }

    /// The scan history was written: say what there is to say.
    fn history_written(&mut self) -> bool {
        if !self
            .history_job
            .as_ref()
            .is_some_and(std::thread::JoinHandle::is_finished)
        {
            return false;
        }
        let note = self
            .history_job
            .take()
            .and_then(|j| j.join().ok())
            .flatten();
        if let (Some(note), Some(b)) = (note, self.browser.as_mut()) {
            b.message = Some(note);
            return true;
        }
        false
    }

    fn new_browser(&self, job: ScanJob) -> Browser {
        let mut b = Browser::new(job);
        b.sort = self.sort;
        b.show_hidden = self.show_hidden;
        b.refresh();
        b
    }

    /// Wait for a running job (after Esc-style cancel), e.g. on exit; a
    /// scan history being written is finished first.
    pub fn stop_job(&mut self) {
        if let Some(job) = &self.running {
            job.cancel();
            self.finish_job();
        }
        if let Some(h) = self.history_job.take() {
            let _ = h.join();
        }
    }

    /// True while a scan or a delete job runs: the event loop then wakes up
    /// periodically.
    pub fn ticking(&self) -> bool {
        self.running.is_some()
            || self.files_pending()
            || self.files_sorting()
            || self.browser.as_ref().is_some_and(Browser::busy)
            || matches!(&self.dialog, Some(Dialog::Suggest(s)) if s.measuring())
            || matches!(&self.dialog, Some(Dialog::Dupes(d)) if d.running())
            || matches!(&self.dialog, Some(Dialog::Growth(g)) if g.running())
            || self.history_job.is_some()
            || matches!(&self.dialog, Some(Dialog::Props(p)) if p.measuring())
    }

    /// How long the event loop may sleep without input: short while a scan
    /// runs (so its end shows at once), [`crate::SCAN_REFRESH`] for other
    /// background work, `None` (block) when idle.
    pub fn wakeup(&self) -> Option<std::time::Duration> {
        if !self.ticking() {
            // `theme = system` looks at the desktop's colors once a second.
            self.follow
                .as_ref()
                .map(|_| crate::core::system_theme::POLL)
        } else if self.running.is_none()
            && (self.files_pending()
                || self.files_sorting()
                || self.browser.as_ref().is_some_and(Browser::busy))
        {
            Some(crate::SCAN_POLL)
        } else {
            Some(crate::SCAN_REFRESH)
        }
    }

    /// Returns true if the screen needs a redraw.
    pub fn tick(&mut self) -> bool {
        if let Some(note) = self
            .follow
            .as_mut()
            .and_then(|f| f.poll(std::time::Instant::now()))
        {
            match (
                note,
                self.screen,
                self.files.as_mut(),
                self.browser.as_mut(),
            ) {
                (Some(n), Screen::Files, Some(f), _) => f.message = Some(n),
                (Some(n), _, _, Some(b)) => b.message = Some(n),
                _ => {}
            }
            return true;
        }
        if self.running.as_ref().is_some_and(Running::finished) {
            self.finish_job();
            self.dupes_back();
            return true;
        }
        let written = self.history_written();
        if self.browser.as_mut().is_some_and(Browser::finish_rescan) {
            // Its nodes belong to the old contents.
            self.dupes = None;
            return true;
        }
        let measured = match &mut self.dialog {
            Some(Dialog::Suggest(s)) => s.poll(),
            Some(Dialog::Dupes(d)) => d.poll(),
            Some(Dialog::Growth(g)) => g.poll(),
            Some(Dialog::Props(p)) => p.poll(),
            _ => false,
        };
        // A running job's counters change continuously.
        let sorted = self.files.as_mut().is_some_and(Files::tick);
        let ticked = self.browser.as_mut().is_some_and(Browser::tick);
        self.record_history();
        written || ticked || measured || sorted || self.running.is_some() || self.files_pending()
    }

    /// The Files view is shown with rows whose details are still unread:
    /// the next frame reads more of them.
    fn files_pending(&self) -> bool {
        self.screen == Screen::Files && self.files.as_ref().is_some_and(|f| f.pending)
    }

    /// The Files view sorts a big folder or reads the recent files list in
    /// the background.
    fn files_sorting(&self) -> bool {
        self.files.as_ref().is_some_and(|f| f.busy() || f.loading())
    }

    fn finish_job(&mut self) {
        let Some(job) = self.running.take() else {
            return;
        };
        match (self.action_view, self.files.as_mut(), self.browser.as_mut()) {
            (Screen::Files, Some(f), _) => {
                // Free space changed: read the disks again.
                f.devices.refresh();
                let mut undo = None;
                let (dialog, message) = actions::finish_with(job, &mut |a| {
                    if !a.gone.is_empty() {
                        if a.action == Action::Move {
                            let renamed: Vec<(PathBuf, PathBuf)> = a
                                .done
                                .iter()
                                .filter_map(|r| Some((r.path.clone(), r.to.clone()?)))
                                .collect();
                            f.follow_renames(&renamed);
                        }
                        f.forget_clipped(a.gone);
                        f.removed(a.gone);
                        if let Some(v) = f.trash.as_mut() {
                            v.removed(a.gone);
                        }
                    }
                    if !a.new.is_empty() {
                        f.arrived(a.new);
                    }
                    if !a.back {
                        undo = crate::core::undo::Undo::of_job(a.action, a.done);
                    }
                });
                f.message = Some(message);
                self.dialog = dialog;
                self.undo = undo;
            }
            (Screen::Storage, _, Some(b)) => self.dialog = actions::finish(b, job),
            // The view is gone: still wait for the job to end.
            _ => {
                let _ = actions::finish_with(job, &mut |_| {});
            }
        }
    }

    /// Show `text` in the status bar of the view the action came from.
    fn note(&mut self, text: &str) {
        let msg = Some(text.to_owned());
        match self.action_view {
            Screen::Files => {
                if let Some(f) = self.files.as_mut() {
                    f.message = msg;
                }
            }
            Screen::Storage => {
                if let Some(b) = self.browser.as_mut() {
                    b.message = msg;
                }
            }
        }
    }

    /// A key. When it changed something, the next frame is the only map
    /// for the mouse (see [`files::Hits`]).
    pub fn on_key(&mut self, key: KeyEvent) -> Flow {
        let flow = self.handle_key(key);
        if flow != Flow::Idle {
            self.screen_changed();
            if let Some(f) = self.files.as_mut() {
                f.last_click = None;
            }
        }
        flow
    }

    /// The terminal has a new size: clicks wait for the next frame, and
    /// the right-click menu closes (it belongs to a place on the old
    /// screen).
    pub fn resized(&mut self, w: u16, h: u16) {
        self.size = (w, h);
        self.screen_changed();
        if let Some(f) = self.files.as_mut() {
            f.menu = None;
        }
    }

    /// Too small to draw (see [`crate::ui::too_small`]): keys other than
    /// Ctrl+C and Esc for a running job, and clicks, do nothing.
    pub fn too_small(&self) -> bool {
        crate::ui::too_small(self.size.0, self.size.1)
    }

    /// The screen changes before the next frame (a key, a resize): clicks
    /// wait for that frame.
    pub fn screen_changed(&mut self) {
        self.clicks.valid = false;
        if let Some(f) = self.files.as_mut() {
            f.hits.valid = false;
        }
    }

    /// The mouse. A left click selects a row (a double click = `Enter`),
    /// a click on a key hint does what the key does, the wheel moves; in
    /// Files also the sidebar, the right-click menu. The help screen closes
    /// on a click; in a dialog only its close key (`Esc`) and the wheel in
    /// a list work: the mouse never answers a question. Ignored: the
    /// middle button, release, drag, moves, any modifier key, and
    /// everything while a job runs, a prompt or the filter is open.
    pub fn on_mouse(&mut self, m: MouseEvent, now: std::time::Instant) -> Flow {
        if !self.mouse || self.too_small() || self.running.is_some() || !m.modifiers.is_empty() {
            return Flow::Idle;
        }
        let left = m.kind == MouseEventKind::Down(MouseButton::Left);
        let flow = if self.help {
            // As any key: a click closes the help.
            self.help = !left;
            if left { Flow::Redraw } else { Flow::Idle }
        } else if self.dialog.is_some() {
            self.dialog_mouse(m)
        } else if self.screen == Screen::Storage {
            self.storage_mouse(m, now)
        } else {
            return self.files_mouse(m, now);
        };
        if flow != Flow::Idle {
            self.screen_changed();
        }
        flow
    }

    /// The mouse in a dialog: a click on its close key (`Esc`, `any key`)
    /// closes it; the wheel moves in a list. Never `y` or another answer.
    fn dialog_mouse(&mut self, m: MouseEvent) -> Flow {
        if !self.clicks.valid {
            return Flow::Idle;
        }
        let list = matches!(
            self.dialog,
            Some(
                Dialog::Picker(_)
                    | Dialog::Suggest(_)
                    | Dialog::Dupes(_)
                    | Dialog::Largest(_)
                    | Dialog::Growth(_)
                    | Dialog::Renames(_)
            )
        );
        let (code, times) = match m.kind {
            MouseEventKind::Down(MouseButton::Left) => match self.clicks.key_at(m.column, m.row) {
                Some("Esc" | "any key") => (KeyCode::Esc, 1),
                _ => return Flow::Idle,
            },
            MouseEventKind::ScrollUp if list => (KeyCode::Up, crate::core::prefs::current().scroll),
            MouseEventKind::ScrollDown if list => {
                (KeyCode::Down, crate::core::prefs::current().scroll)
            }
            _ => return Flow::Idle,
        };
        let mut flow = Flow::Idle;
        for _ in 0..times {
            if self.dialog.is_none() {
                break;
            }
            if self.dialog_key(KeyEvent::new(code, KeyModifiers::NONE)) != Flow::Idle {
                flow = Flow::Redraw;
            }
        }
        if self.running.is_none() {
            self.dupes_back();
        }
        flow
    }

    /// The mouse in Storage (disk list or a scanned folder): a click on a
    /// row selects it, a second one on it does `Enter`; a click on a hint
    /// of the bottom bar does what its key does (never `D`); the wheel
    /// moves. Nothing while searching (the text field has the keys).
    fn storage_mouse(&mut self, m: MouseEvent, now: std::time::Instant) -> Flow {
        if !self.clicks.valid || self.browser.as_ref().is_some_and(|b| b.searching) {
            return Flow::Idle;
        }
        let (x, y) = (m.column, m.row);
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(key) = self.clicks.key_at(x, y).and_then(files::bar_key) {
                    self.clicks.last = None;
                    return self.storage_key(key);
                }
                let Some(i) = self.clicks.list.at(x, y) else {
                    return Flow::Idle;
                };
                let again = self.clicks.last.is_some_and(|(t, j)| {
                    j == i && now.saturating_duration_since(t) <= files::double_click()
                });
                if again {
                    self.clicks.last = None;
                    return self.storage_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
                self.clicks.last = Some((now, i));
                let slot = match self.browser.as_mut() {
                    Some(b) => &mut b.selected,
                    None => &mut self.disks.selected,
                };
                if *slot == i {
                    return Flow::Idle;
                }
                *slot = i;
                Flow::Redraw
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let code = if m.kind == MouseEventKind::ScrollUp {
                    KeyCode::Up
                } else {
                    KeyCode::Down
                };
                let mut flow = Flow::Idle;
                for _ in 0..crate::core::prefs::current().scroll {
                    if self.storage_key(KeyEvent::new(code, KeyModifiers::NONE)) != Flow::Idle {
                        flow = Flow::Redraw;
                    }
                }
                flow
            }
            _ => Flow::Idle,
        }
    }

    /// A key in Storage that is already the action's default key (from a
    /// click: no translation).
    fn storage_key(&mut self, key: KeyEvent) -> Flow {
        match self.browser {
            Some(_) => self.browser_key(key),
            None => self.disk_key(key),
        }
    }

    /// The mouse in the Files view (no dialog, help or job).
    fn files_mouse(&mut self, m: MouseEvent, now: std::time::Instant) -> Flow {
        let Some(f) = self.files.as_mut() else {
            return Flow::Idle;
        };
        if f.prompt.is_some() || f.searching {
            return Flow::Idle;
        }
        let flow = match m.kind {
            MouseEventKind::Down(MouseButton::Left) => f.click(m.column, m.row, now),
            MouseEventKind::Down(MouseButton::Right) => f.right_click(m.column, m.row),
            MouseEventKind::ScrollUp => f.wheel(-1),
            MouseEventKind::ScrollDown => f.wheel(1),
            _ => return Flow::Idle,
        };
        let flow = self.files_flow(flow);
        if flow != Flow::Idle {
            self.screen_changed();
        }
        flow
    }

    /// Whether the terminal must now report the mouse, if that differs
    /// from what it was last told: on with the setting on (Files and
    /// Storage), else off.
    pub fn take_mouse_change(&mut self) -> Option<bool> {
        let want = self.mouse;
        (want != self.mouse_sent).then(|| {
            self.mouse_sent = want;
            want
        })
    }

    fn handle_key(&mut self, key: KeyEvent) -> Flow {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return Flow::Idle;
        }
        if is_ctrl_c(&key) {
            // Let a delete job stop cleanly between entries before quitting.
            if let Some(job) = &self.running {
                job.cancel();
                self.finish_job();
            }
            return Flow::Quit;
        }
        if let Some(job) = &self.running {
            if key.code == KeyCode::Esc && !job.cancelling() {
                job.cancel();
                return Flow::Redraw;
            }
            return Flow::Idle;
        }
        // Nothing that cannot be seen acts: a hidden question never takes
        // a `y`.
        if self.too_small() {
            return Flow::Idle;
        }
        if self.dialog.is_some() {
            let flow = self.dialog_key(key);
            if self.running.is_none() {
                self.dupes_back();
            }
            return flow;
        }
        if self.help {
            self.help = false;
            return Flow::Redraw;
        }
        use crate::core::keys::{self, Group};
        if self.screen == Screen::Files {
            // Text fields keep every key; elsewhere the user's keys count.
            let typing = self.files.as_ref().is_some_and(Files::typing);
            let key = if typing {
                key
            } else {
                match keys::with(|k| k.translate(Group::Files, key)) {
                    Some(k) => k,
                    None => return Flow::Idle,
                }
            };
            return self.files_key(key);
        }
        if let Some(b) = &mut self.browser
            && b.searching
        {
            return search_key(b, key);
        }
        let Some(key) = keys::with(|k| k.translate(Group::Storage, key)) else {
            return Flow::Idle;
        };
        match &mut self.browser {
            Some(_) => self.browser_key(key),
            None => self.disk_key(key),
        }
    }

    fn disk_key(&mut self, key: KeyEvent) -> Flow {
        let d = &mut self.disks;
        let last = d.disks.len().saturating_sub(1);
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return Flow::Quit,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Up | KeyCode::Char('k') => d.selected = d.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => d.selected = (d.selected + 1).min(last),
            KeyCode::Home | KeyCode::Char('g') | KeyCode::PageUp => d.selected = 0,
            KeyCode::End | KeyCode::Char('G') | KeyCode::PageDown => d.selected = last,
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.open_disk(),
            KeyCode::Char('x') => self.open_suggestions(),
            KeyCode::Tab => self.show_files(None),
            KeyCode::Char(',') => return self.open_settings(),
            _ => return Flow::Idle,
        }
        Flow::Redraw
    }

    /// `,` in Storage: the Settings screen (it lives in Files).
    fn open_settings(&mut self) -> Flow {
        self.show_files(None);
        self.files_flow(files::Flow::OpenSettings)
    }

    fn files_key(&mut self, key: KeyEvent) -> Flow {
        let Some(f) = self.files.as_mut() else {
            self.screen = Screen::Storage;
            return Flow::Redraw;
        };
        let flow = f.key(key);
        self.files_flow(flow)
    }

    /// Carry out what the Files view asked for (a key or the mouse).
    fn files_flow(&mut self, flow: files::Flow) -> Flow {
        let Some(f) = self.files.as_mut() else {
            self.screen = Screen::Storage;
            return Flow::Redraw;
        };
        match flow {
            files::Flow::Redraw => Flow::Redraw,
            files::Flow::Idle => Flow::Idle,
            files::Flow::Quit => Flow::Quit,
            files::Flow::Storage => {
                self.screen = Screen::Storage;
                Flow::Redraw
            }
            files::Flow::Help => {
                self.help = true;
                Flow::Redraw
            }
            files::Flow::Analyze(path) => {
                self.analyze(&path);
                Flow::Redraw
            }
            files::Flow::Act(action) => {
                self.ask_files(action);
                Flow::Redraw
            }
            files::Flow::RenameMany(batch) => {
                self.action_view = Screen::Files;
                let p = files::rename_many::preview(*batch, &Guard::from_system());
                self.dialog = Some(Dialog::Renames(Box::new(p)));
                Flow::Redraw
            }
            files::Flow::Paste(dest) => {
                let dialog = f.clip.as_ref().map(|c| {
                    actions::confirm_paste(&c.items, c.action, dest, Guard::from_system())
                });
                if dialog.is_some() {
                    self.action_view = Screen::Files;
                    self.dialog = dialog;
                }
                Flow::Redraw
            }
            files::Flow::Undo => {
                match self.undo.clone() {
                    None => f.message = Some("Nothing to undo.".to_owned()),
                    Some(u) => {
                        self.action_view = Screen::Files;
                        self.dialog = Some(actions::confirm_undo(u, self.dry_run));
                    }
                }
                Flow::Redraw
            }
            files::Flow::OpenTrash => {
                f.close_views();
                f.trash = Some(open_trash());
                Flow::Redraw
            }
            files::Flow::OpenRecents => {
                f.close_views();
                f.recents = Some(open_recents());
                Flow::Redraw
            }
            files::Flow::TrashAct(action, all) => {
                let (items, refused) = match f.trash.as_mut() {
                    Some(v) => v.targets(action, all),
                    None => return Flow::Idle,
                };
                self.action_view = Screen::Files;
                self.dialog = actions::confirm_trash(action, items, refused, Guard::from_system());
                Flow::Redraw
            }
            files::Flow::Pin(dir) => {
                self.ask_pin(dir);
                Flow::Redraw
            }
            files::Flow::Terminal(dir, shown) => {
                self.ask_terminal(dir, shown);
                Flow::Redraw
            }
            files::Flow::TrashStrays => {
                self.action_view = Screen::Files;
                let strays = f
                    .trash
                    .as_ref()
                    .map(|v| v.strays.clone())
                    .unwrap_or_default();
                self.dialog = Some(Dialog::Strays(strays));
                Flow::Redraw
            }
            files::Flow::Props(path) => {
                self.action_view = Screen::Files;
                self.dialog = Some(Dialog::Props(Box::new(files::props::Props::read(&path))));
                Flow::Redraw
            }
            files::Flow::OpenSettings => {
                let view = self.settings_view();
                if let Some(f) = self.files.as_mut() {
                    f.close_views();
                    f.settings = Some(view);
                }
                Flow::Redraw
            }
            files::Flow::Setting(s) => {
                let log = crate::core::log::Log::open_default(self.dry_run);
                self.change_setting(s, log);
                Flow::Redraw
            }
            files::Flow::Keys(edit) => {
                let log = crate::core::log::Log::open_default(self.dry_run);
                self.change_keys(&edit, log);
                Flow::Redraw
            }
            files::Flow::Text(t, value) => {
                let log = crate::core::log::Log::open_default(self.dry_run);
                self.change_text(t, value, log);
                Flow::Redraw
            }
            files::Flow::Problems(lines) => {
                self.action_view = Screen::Files;
                let title = match lines.len() {
                    1 => "The config file: 1 problem".to_owned(),
                    n => format!("The config file: {n} problems"),
                };
                self.dialog = Some(Dialog::Notice { title, lines });
                Flow::Redraw
            }
            files::Flow::Edit(req) => {
                let log = crate::core::log::Log::open_default(self.dry_run);
                self.edit_files(req, log, Guard::from_system());
                Flow::Redraw
            }
        }
    }

    /// `A` in Files: scan that folder in the Storage view (`q` there goes
    /// back to the disk list, `Tab` back to Files).
    fn analyze(&mut self, path: &Path) {
        match scan::open_root(path, &self.opts) {
            Ok(root) => {
                self.browser = Some(self.new_browser(ScanJob::start(root, self.opts)));
                self.from_disks = true;
                self.screen = Screen::Storage;
            }
            Err(e) => {
                if let Some(f) = self.files.as_mut() {
                    f.message = Some(format!("Cannot scan {}: {e}", path.display()));
                }
            }
        }
    }

    /// The pins changed (config read or written).
    fn set_pins(&mut self, pins: Vec<PathBuf>) {
        if let Some(f) = self.files.as_mut() {
            f.pins = files::views::pinned::Pins::new(pins.clone());
        }
        self.pins = pins;
    }

    /// `P` in Files: ask before pinning or unpinning `dir`.
    fn ask_pin(&mut self, dir: PathBuf) {
        self.action_view = Screen::Files;
        let Some(file) = self.config_file.clone() else {
            self.note("Not pinned: no place for the config file (HOME is not set).");
            return;
        };
        let pinned = self.files.as_ref().and_then(|f| f.pins.find(&dir));
        let (dir, on) = match pinned {
            Some(p) => (p.to_owned(), false),
            None => (dir, true),
        };
        self.dialog = Some(Dialog::Pin { dir, on, file });
    }

    /// The Settings screen with the current values.
    fn settings_view(&self) -> SettingsView {
        let env = std::env::var_os("TERMINAL").filter(|t| !t.is_empty());
        let terminal = match (&self.terminal, env) {
            (Some(t), _) => (t.clone(), files::views::settings::FROM_CONFIG),
            (None, Some(t)) => (t.to_string_lossy().into_owned(), "from $TERMINAL"),
            (None, None) => ("automatic".to_owned(), "the first terminal found in PATH"),
        };
        SettingsView {
            selected: 0,
            offset: 0,
            page: 10,
            values: self.values.clone(),
            terminal,
            no_color: std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()),
            few_colors: crate::core::theme::Depth::current() == crate::core::theme::Depth::Ansi16,
            ascii: crate::core::theme::ascii_only(),
            file: self.config_file.clone(),
            dry_run: self.dry_run,
            keys: None,
            problems: self
                .config_file
                .as_deref()
                .map(|f| crate::core::config::load_all(f).1)
                .unwrap_or_default(),
            field: None,
        }
    }

    /// A step on the Settings screen: save the setting (logged first; a
    /// dry run saves nothing), then use it at once.
    fn change_setting(&mut self, s: Setting, log: std::io::Result<crate::core::log::Log>) {
        self.action_view = Screen::Files;
        let Some(file) = self.config_file.clone() else {
            self.note("Not saved: no place for the config file (HOME is not set).");
            return;
        };
        let line = format!("{} = {}", s.key(), s.value());
        let result = match log {
            Err(e) => Err(format!("Not saved: the action log cannot be opened ({e}).")),
            Ok(log) => crate::core::config::set_setting(&log, &file, s),
        };
        match result {
            Ok(crate::core::entry::Done::DryRun) => {
                self.apply_setting(s);
                self.note(&format!(
                    "DRY-RUN: not saved; {line} for this session only."
                ));
            }
            Ok(_) => {
                self.apply_setting(s);
                self.note(&format!("Saved: {line}"));
            }
            Err(e) if e.starts_with("Done,") => {
                self.apply_setting(s);
                self.dialog = Some(Dialog::Notice {
                    title: format!("Saved: {line}"),
                    lines: vec![e],
                });
            }
            Err(e) => {
                self.dialog = Some(Dialog::Notice {
                    title: "Not saved: nothing changed".to_owned(),
                    lines: vec![e],
                });
            }
        }
    }

    /// The terminal or the start folder typed on the Settings screen: save
    /// it (logged first; a dry run saves nothing), then use it.
    fn change_text(
        &mut self,
        t: crate::core::config::Text,
        value: Option<String>,
        log: std::io::Result<crate::core::log::Log>,
    ) {
        use crate::core::config::Text;
        self.action_view = Screen::Files;
        let Some(file) = self.config_file.clone() else {
            self.note("Not saved: no place for the config file (HOME is not set).");
            return;
        };
        let what = match &value {
            Some(v) => format!("{} = {v}", t.key()),
            None => format!("{} back to the default", t.key()),
        };
        let result = match log {
            Err(e) => Err(format!("Not saved: the action log cannot be opened ({e}).")),
            Ok(log) => crate::core::config::set_text(&log, &file, t, value.as_deref()),
        };
        let used = match &result {
            Ok(crate::core::entry::Done::DryRun) => {
                format!("DRY-RUN: not saved; {what} for this session only.")
            }
            Ok(_) => format!("Saved: {what}"),
            Err(e) if e.starts_with("Done,") => {
                self.dialog = Some(Dialog::Notice {
                    title: format!("Saved: {what}"),
                    lines: vec![e.clone()],
                });
                String::new()
            }
            Err(e) => {
                self.dialog = Some(Dialog::Notice {
                    title: "Not saved: nothing changed".to_owned(),
                    lines: vec![e.clone()],
                });
                return;
            }
        };
        match t {
            Text::Terminal => self.terminal = value,
            Text::Opener => {
                crate::core::desktop::set_opener(value.clone());
                self.values.opener = value;
            }
            Text::Start => self.values.start = value,
        }
        let view = self.settings_view();
        if let Some(v) = self.files.as_mut().and_then(|f| f.settings.as_mut()) {
            v.values = view.values;
            v.terminal = view.terminal;
        }
        if !used.is_empty() {
            self.note(&used);
        }
    }

    /// A change on the Keys screen: check it whole (no key taken from
    /// another action without the swap question), save it (logged first;
    /// a dry run saves nothing), then use it at once.
    fn change_keys(
        &mut self,
        edit: &crate::core::keys::KeyEdit,
        log: std::io::Result<crate::core::log::Log>,
    ) {
        use crate::core::keys::{self, Keymap};
        self.action_view = Screen::Files;
        let want = if edit.all {
            Ok(Keymap::default())
        } else {
            keys::with(|k| k.with_changes(&edit.changes))
        };
        let want = match want {
            Ok(k) => k,
            Err(why) => {
                self.note(&format!("Not changed: {why}."));
                return;
            }
        };
        let Some(file) = self.config_file.clone() else {
            self.note("Not saved: no place for the config file (HOME is not set).");
            return;
        };
        let what = edit.summary();
        let result = match log {
            Err(e) => Err(format!("Not saved: the action log cannot be opened ({e}).")),
            Ok(log) => crate::core::config::set_keys(&log, &file, edit, &want),
        };
        match result {
            Ok(crate::core::entry::Done::DryRun) => {
                keys::set_current(want);
                self.note(&format!(
                    "DRY-RUN: not saved; {what} for this session only."
                ));
            }
            Ok(_) => {
                keys::set_current(want);
                self.note(&format!("Saved: {what}"));
            }
            Err(e) if e.starts_with("Done,") => {
                keys::set_current(want);
                self.dialog = Some(Dialog::Notice {
                    title: format!("Saved: {what}"),
                    lines: vec![e],
                });
            }
            Err(e) => {
                self.dialog = Some(Dialog::Notice {
                    title: "Not saved: nothing changed".to_owned(),
                    lines: vec![e],
                });
            }
        }
    }

    /// Use a setting now: colors and icons at once, hidden entries and the
    /// sorting in the lists shown.
    fn apply_setting(&mut self, s: Setting) {
        match s {
            Setting::Theme(t) => {
                self.values.theme = t;
                let note = crate::core::system_theme::use_theme(t, &mut self.follow);
                if let (Some(f), Some(n)) = (self.files.as_mut(), note) {
                    f.message = Some(n);
                }
            }
            Setting::Icons(i) => {
                self.values.icons = i;
                i.effective(!crate::core::theme::ascii_only()).set_current();
            }
            Setting::Hidden(on) => {
                self.values.hidden = Some(on);
                self.show_hidden = on;
                self.files_hidden = on;
                if let Some(f) = self.files.as_mut() {
                    f.set_hidden(on);
                }
                if let Some(b) = self.browser.as_mut() {
                    b.show_hidden = on;
                    b.refresh();
                }
            }
            Setting::Mouse(on) => {
                self.values.mouse = on;
                self.mouse = on;
            }
            Setting::Look(l) => {
                self.values.look = l;
                l.set_current();
            }
            Setting::Sort(k) => {
                self.values.sort = k;
                self.sort = k;
                if let Some(b) = self.browser.as_mut() {
                    b.sort = k;
                    b.refresh();
                }
            }
            Setting::DirsFirst(_) | Setting::FilesSort(_) | Setting::FilesReverse(_) => {
                match s {
                    Setting::DirsFirst(on) => {
                        self.values.dirs_first = on;
                        self.dirs_first = on;
                    }
                    Setting::FilesSort(o) => self.values.files_sort = o,
                    Setting::FilesReverse(on) => self.values.files_reverse = on,
                    _ => {}
                }
                if let Some(f) = self.files.as_mut() {
                    f.resort(Sorting {
                        order: self.values.files_sort,
                        reverse: self.values.files_reverse,
                        dirs_first: self.dirs_first,
                    });
                }
            }
            Setting::Dates(on) => self.values.prefs.relative_dates = on,
            Setting::Units(u) => self.values.prefs.units = u,
            Setting::SizeColors(on) => self.values.prefs.size_colors = on,
            Setting::DiskBars(on) => self.values.prefs.disk_bars = on,
            Setting::SidebarWidth(w) => self.values.prefs.sidebar_width = w,
            Setting::Scroll(n) => self.values.prefs.scroll = n,
            Setting::DoubleClick(ms) => self.values.prefs.double_click_ms = ms,
            Setting::Sidebar(mode) => {
                self.values.sidebar = mode;
                if let Some(f) = self.files.as_mut() {
                    f.sidebar = mode;
                    f.sidebar_set = None;
                }
            }
            Setting::History(on) => {
                self.values.history = on;
                self.set_history(on);
            }
            Setting::Preview(on) => {
                self.values.preview = on;
                if let Some(f) = self.files.as_mut()
                    && f.preview.is_some() != on
                {
                    f.preview = on.then(files::preview::Previewer::default);
                }
            }
            Setting::StartView(v) => self.values.start_view = v,
        }
        crate::core::prefs::set_current(self.values.prefs);
        if let Some(v) = self.files.as_mut().and_then(|f| f.settings.as_mut()) {
            v.values = self.values.clone();
        }
    }

    /// `t`: find the terminal program, then ask (showing its full path).
    fn ask_terminal(&mut self, dir: PathBuf, shown: PathBuf) {
        self.action_view = Screen::Files;
        let found = files::terminal::find(
            self.terminal.as_deref(),
            std::env::var_os("TERMINAL").as_deref(),
            std::env::var_os("PATH").as_deref(),
            &[&dir, &shown],
        );
        match found {
            Ok(program) => {
                self.dialog = Some(Dialog::Terminal {
                    dir,
                    program,
                    shown,
                });
            }
            Err(e) => {
                self.dialog = Some(Dialog::Notice {
                    title: "Not started: nothing happens".to_owned(),
                    lines: vec![e],
                });
            }
        }
    }

    /// `y` on the terminal question: log, then start (dry-run: log only).
    fn start_terminal(
        &mut self,
        dir: &Path,
        program: &Path,
        shown: &Path,
        log: std::io::Result<crate::core::log::Log>,
    ) {
        let result = match log {
            Err(e) => Err(format!("the action log cannot be opened ({e})")),
            Ok(log) => files::terminal::start(&log, dir, program, &[dir, shown]),
        };
        let (p, d) = (program.display(), dir.display());
        match result {
            Ok(crate::core::entry::Done::DryRun) => {
                self.note(&format!("DRY-RUN: would start {p} in {d}"));
            }
            Ok(_) => self.note(&format!("Started {p} in {d}")),
            Err(e) => {
                self.dialog = Some(Dialog::Notice {
                    title: "Not started: nothing happens".to_owned(),
                    lines: vec![e],
                });
            }
        }
    }

    /// `y` on the stray info question: remove each one (logged first).
    fn drop_strays(
        &mut self,
        trash: Option<&crate::core::trash::Trash>,
        paths: &[PathBuf],
        log: std::io::Result<crate::core::log::Log>,
    ) {
        let (trash, log) = match (trash, log) {
            (_, Err(e)) => {
                return self.refuse(format!("the action log cannot be opened ({e})"));
            }
            (None, _) => return self.refuse("no trash folder (HOME is not set)".to_owned()),
            (Some(t), Ok(l)) => (t, l),
        };
        let (mut done, mut problems, mut dry) = (Vec::new(), Vec::new(), false);
        for p in paths {
            match trash.drop_stray_info(&log, p) {
                Ok(crate::core::entry::Done::DryRun) => dry = true,
                Ok(_) => done.push(p.clone()),
                Err(e) => problems.push(format!(
                    "{}: {e}",
                    crate::ui::display_name(p.as_os_str().as_encoded_bytes())
                )),
            }
        }
        if let Some(v) = self.files.as_mut().and_then(|f| f.trash.as_mut()) {
            v.strays_removed(&done);
        }
        let text = if dry {
            "DRY-RUN: logged, no info file was removed.".to_owned()
        } else {
            format!(
                "Removed {}.",
                crate::ui::count(done.len() as u64, "info file", "info files")
            )
        };
        self.note(&text);
        if !problems.is_empty() {
            self.dialog = Some(Dialog::Notice {
                title: format!("{text} Left alone:"),
                lines: problems,
            });
        }
    }

    fn refuse(&mut self, why: String) {
        self.dialog = Some(Dialog::Notice {
            title: "Refused: nothing happens".to_owned(),
            lines: vec![why],
        });
    }

    /// `y` on the pin question: change the config file (logged first).
    fn pin(
        &mut self,
        dir: &Path,
        on: bool,
        file: &Path,
        log: std::io::Result<crate::core::log::Log>,
    ) {
        let result = match log {
            Err(e) => Err(format!(
                "Nothing done: the action log cannot be opened ({e})."
            )),
            Ok(log) => crate::core::config::set_pin(&log, file, dir, on),
        };
        match result {
            Ok((crate::core::entry::Done::DryRun, _)) => {
                self.note("DRY-RUN: logged, the config file was not changed.");
            }
            Ok((_, pins)) => {
                self.set_pins(pins);
                let what = if on { "Pinned" } else { "Unpinned" };
                self.note(&format!("{what}: {}", dir.display()));
            }
            Err(e) => {
                self.dialog = Some(Dialog::Notice {
                    title: "Refused: nothing happens".to_owned(),
                    lines: vec![e],
                });
            }
        }
    }

    /// Add `text` to the message of Files, after the one shown (joined with
    /// ` · `): a message never replaces another one unseen. The status bar
    /// cuts a long line at its end, so the first message stays whole.
    pub fn add_files_message(&mut self, text: &str) {
        if let Some(f) = self.files.as_mut() {
            f.message = Some(match f.message.take() {
                Some(first) => format!("{first} · {text}"),
                None => text.to_owned(),
            });
        }
    }

    /// Switch to the Files view, showing `path` (or where it was; the first
    /// time the home folder).
    pub fn show_files(&mut self, path: Option<PathBuf>) {
        self.screen = Screen::Files;
        match (&mut self.files, path) {
            (Some(f), Some(p)) => f.go(&p, None),
            (Some(_), None) => {}
            (None, p) => {
                // The start folder of the config file, if it is a folder.
                let start = self.values.start.as_ref().map(PathBuf::from);
                let missing = start
                    .as_ref()
                    .filter(|s| p.is_none() && !s.is_dir())
                    .cloned();
                let p = p
                    .or(start.filter(|s| s.is_dir()))
                    .unwrap_or_else(start_folder);
                let sorting = Sorting {
                    order: self.values.files_sort,
                    reverse: self.values.files_reverse,
                    dirs_first: self.dirs_first,
                };
                let mut f = Files::new(&p, sorting, self.files_hidden);
                f.pins = files::views::pinned::Pins::new(self.pins.clone());
                f.devices = files::views::devices::Devices::load();
                f.sidebar = self.values.sidebar;
                if self.values.preview {
                    f.preview = Some(files::preview::Previewer::default());
                }
                if let Some(m) = missing {
                    f.message = Some(format!(
                        "The start folder {} is not there: the home folder is shown.",
                        m.display()
                    ));
                }
                self.files = Some(f);
            }
        }
    }

    fn open_disk(&mut self) {
        let Some(disk) = self.disks.disks.get(self.disks.selected) else {
            return;
        };
        // A disk scan stays on that disk (no /proc, no other drives).
        let opts = Options {
            one_file_system: true,
            ..self.opts
        };
        match scan::open_root(&disk.mount_point, &opts) {
            Ok(root) => {
                self.disks.message = None;
                self.browser = Some(self.new_browser(ScanJob::start(root, opts)));
            }
            Err(e) => {
                self.disks.message =
                    Some(format!("Cannot open {}: {e}", disk.mount_point.display()));
            }
        }
    }

    fn browser_key(&mut self, key: KeyEvent) -> Flow {
        let b = self.browser.as_mut().expect("browser is open");
        let had_message = b.message.take().is_some();
        match key.code {
            KeyCode::Char('q') => return self.back(),
            KeyCode::Esc if b.rescan.is_some() => b.stop_rescan(),
            KeyCode::Esc if !b.filter.is_empty() => b.clear_filter(),
            KeyCode::Esc => return self.back(),
            KeyCode::Char('?') => self.help = true,
            KeyCode::Tab => self.show_files(None),
            KeyCode::Char(',') => return self.open_settings(),
            KeyCode::Char('f') => {
                let path = PathBuf::from(OsStr::from_bytes(&b.job.lock().path(b.dir)));
                self.show_files(Some(path));
            }
            KeyCode::Up | KeyCode::Char('k') => b.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => b.move_by(1),
            KeyCode::PageUp => b.page_up(),
            KeyCode::PageDown => b.page_down(),
            KeyCode::Home | KeyCode::Char('g') => b.top(),
            KeyCode::End | KeyCode::Char('G') => b.bottom(),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if !b.enter() {
                    return Flow::Idle;
                }
            }
            KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') => {
                if !b.leave() {
                    return Flow::Idle;
                }
            }
            KeyCode::Char('s') => b.cycle_sort(),
            KeyCode::Char('S') => b.toggle_reverse(),
            KeyCode::Char('.') => b.toggle_hidden(),
            KeyCode::Char('/') => b.start_search(),
            KeyCode::Char(' ') => b.toggle_mark(),
            KeyCode::Char('a') => b.mark_all(),
            KeyCode::Char('i') => b.invert_marks(),
            KeyCode::Char('d') => self.ask(Action::Trash),
            KeyCode::Char('D') => self.ask(Action::Delete),
            KeyCode::Char('m') => self.ask(Action::Move),
            KeyCode::Char('c') => self.ask(Action::Copy),
            KeyCode::Char('r') | KeyCode::F(5) => match b.start_rescan() {
                // A list of duplicates holds nodes of the old contents.
                Ok(()) => self.dupes = None,
                Err(e) => b.message = Some(e),
            },
            KeyCode::Char('x') => {
                if b.busy() {
                    b.message = Some("Wait until the scan is done.".to_owned());
                } else {
                    self.open_suggestions();
                }
            }
            KeyCode::Char('F') => {
                if b.busy() {
                    b.message = Some("Wait until the scan is done.".to_owned());
                } else if let Some(mut d) = self.dupes.take() {
                    d.prune(&b.job.lock());
                    self.dialog = Some(Dialog::Dupes(d));
                } else {
                    let d = Dupes::start(Arc::clone(&b.job.tree), b.dir);
                    self.dialog = Some(Dialog::Dupes(Box::new(d)));
                }
            }
            KeyCode::Char('n') => {
                if b.busy() {
                    b.message = Some("Wait until the scan is done.".to_owned());
                } else if let Some(dir) = self.history_dir.clone() {
                    let g = crate::storage::history::Growth::start(
                        dir,
                        Arc::clone(&b.job.tree),
                        crate::storage::history::opts_bits(b.job.opts),
                        b.recorded_at,
                    );
                    self.dialog = Some(Dialog::Growth(Box::new(g)));
                } else {
                    b.message = Some(
                        "The scan history is off (Settings: Scan history) or has no place (HOME is not set).".to_owned(),
                    );
                }
            }
            KeyCode::Char('L') => {
                if b.busy() {
                    b.message = Some("Wait until the scan is done.".to_owned());
                } else {
                    let l = Largest::open(&b.job.lock());
                    self.dialog = Some(Dialog::Largest(Box::new(l)));
                }
            }
            KeyCode::Char('o') => {
                b.message = Some(match crate::core::desktop::open_selected(b) {
                    Ok(msg) | Err(msg) => msg,
                });
            }
            KeyCode::Char('y') => {
                b.message = Some(match crate::core::desktop::copy_selected_path(b) {
                    Ok(msg) | Err(msg) => msg,
                });
            }
            _ if had_message => {}
            _ => return Flow::Idle,
        }
        Flow::Redraw
    }

    /// `d` / `D`: show the confirmation for the marked or selected entries.
    /// Carry out a rename or a new folder or file from Files (instant, so
    /// no background job). Without a working log or guard nothing happens.
    fn edit_files(
        &mut self,
        req: files::EditRequest,
        log: std::io::Result<crate::core::log::Log>,
        guard: std::io::Result<Guard>,
    ) {
        use crate::core::entry;
        let Some(f) = self.files.as_mut() else {
            return;
        };
        let result = match (log, guard) {
            (Err(e), _) => Err(format!(
                "Nothing done: the action log cannot be opened ({e})."
            )),
            (_, Err(e)) => Err(format!("Nothing done: safety check not available ({e}).")),
            (Ok(log), Ok(guard)) => match (req.kind, &req.old) {
                (files::EditKind::Rename, Some(old)) => {
                    entry::rename(&log, &guard, &req.dir, old, &req.new)
                }
                (files::EditKind::NewFolder, _) => {
                    entry::create(&log, &guard, &req.dir, &req.new, true)
                }
                (files::EditKind::NewFile, _) => {
                    entry::create(&log, &guard, &req.dir, &req.new, false)
                }
                (files::EditKind::Rename, None) => Err("Nothing to rename.".to_owned()),
            },
        };
        if result.is_ok() {
            self.undo = match (req.kind, &req.old) {
                (files::EditKind::Rename, Some(old)) => {
                    crate::core::undo::Undo::of_rename(&req.dir, old, &req.new)
                }
                _ => None,
            };
        }
        f.edited(req, result);
    }

    /// `d` / `D` in Files: confirm, then the same engine as Storage.
    fn ask_files(&mut self, action: Action) {
        let Some(f) = self.files.as_mut() else {
            return;
        };
        let items = f.action_items();
        self.action_view = Screen::Files;
        self.dialog = actions::confirm_for(items, action, Guard::from_system(), false);
    }

    fn ask(&mut self, action: Action) {
        self.action_view = Screen::Storage;
        let b = self.browser.as_mut().expect("browser is open");
        if b.busy() {
            b.message = Some("Wait until the scan is done.".to_owned());
            return;
        }
        self.dialog = actions::prepare(b, action, Guard::from_system());
    }

    /// Keys of the duplicates list: look, mark, show a file in the list,
    /// move marked copies to the trash (asks first). Esc closes it (a
    /// running comparison stops).
    /// Keys in the preview of renaming many items: `y` starts it (only when
    /// no line is refused), Esc goes back to the prompt.
    fn renames_key(&mut self, mut p: Box<files::rename_many::Preview>, key: KeyEvent) -> Flow {
        let page = 10;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                if let Some(f) = self.files.as_mut() {
                    f.many = Some(p.batch);
                }
                return Flow::Redraw;
            }
            KeyCode::Char('y') if p.ready() => {
                let c = actions::confirm_renames(&p);
                self.launch(c);
                return Flow::Redraw;
            }
            KeyCode::Up | KeyCode::Char('k') => p.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => p.move_by(1),
            KeyCode::PageUp => p.move_by(-page),
            KeyCode::PageDown => p.move_by(page),
            KeyCode::Home | KeyCode::Char('g') => p.move_by(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => p.move_by(isize::MAX / 2),
            _ => {
                self.dialog = Some(Dialog::Renames(p));
                return Flow::Idle;
            }
        }
        self.dialog = Some(Dialog::Renames(p));
        Flow::Redraw
    }

    fn dupes_key(&mut self, mut d: Box<Dupes>, key: KeyEvent) -> Flow {
        d.note = None;
        let page = 10;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'F') => return Flow::Redraw,
            KeyCode::Up | KeyCode::Char('k') => _ = d.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => _ = d.move_by(1),
            KeyCode::PageUp => _ = d.move_by(-page),
            KeyCode::PageDown => _ = d.move_by(page),
            KeyCode::Home | KeyCode::Char('g') => _ = d.move_by(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => _ = d.move_by(isize::MAX / 2),
            KeyCode::Char(' ') if !d.running() => _ = d.toggle_mark(),
            KeyCode::Char('y') => {
                if let Some(f) = d.selected_file() {
                    d.note = Some(match crate::core::desktop::copy_text(f.path.as_os_str()) {
                        Ok(()) => format!("Path copied: {}", f.path.display()),
                        Err(e) => e,
                    });
                }
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') if !d.running() => {
                if let (Some(f), Some(b)) = (d.selected_file(), self.browser.as_mut()) {
                    b.jump_to(f.node);
                    b.message = Some("F: back to the duplicate files".to_owned());
                    self.dupes = Some(d);
                    return Flow::Redraw;
                }
            }
            KeyCode::Char('d') if !d.running() => match d.to_trash() {
                Err(why) => d.note = Some(why),
                Ok((files, stays)) => {
                    let mut compared: HashMap<u32, (Stamp, Vec<(PathBuf, Stamp)>)> = files
                        .iter()
                        .map(|(f, keep)| (f.node, (f.stamp, keep.clone())))
                        .collect();
                    let items = files
                        .into_iter()
                        .map(|(f, _)| Item {
                            id: f.node,
                            path: f.path,
                            size: f.stamp.size,
                            entries: 1,
                        })
                        .collect();
                    self.action_view = Screen::Storage;
                    let mut dialog =
                        actions::confirm_for(items, Action::Trash, Guard::from_system(), true);
                    if let Some(Dialog::Confirm(c)) = dialog.as_mut() {
                        for (node, t) in c.nodes.iter().zip(&mut c.targets) {
                            if let Some((stamp, keep)) = compared.remove(node) {
                                t.stamp = Some((stamp, Since::Compared));
                                t.keep = keep;
                            }
                        }
                        c.stays = stays;
                    }
                    self.dialog = dialog;
                    self.dupes = Some(d);
                    self.dupes_return = true;
                    return Flow::Redraw;
                }
            },
            _ => {}
        }
        self.dialog = Some(Dialog::Dupes(d));
        Flow::Redraw
    }

    /// After the trash question (cancelled) or job for marked duplicates:
    /// the list again, without the copies that are gone.
    fn dupes_back(&mut self) {
        if !self.dupes_return || self.dialog.is_some() || self.running.is_some() {
            return;
        }
        self.dupes_return = false;
        if let (Some(mut d), Some(b)) = (self.dupes.take(), self.browser.as_ref()) {
            d.prune(&b.job.lock());
            self.dialog = Some(Dialog::Dupes(d));
        }
    }

    /// Keys in the growth list: move, `←`/`→` an older or newer earlier
    /// scan, Enter shows the folder.
    fn growth_key(&mut self, mut g: Box<crate::storage::history::Growth>, key: KeyEvent) -> Flow {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'n') => return Flow::Redraw,
            KeyCode::Up | KeyCode::Char('k') => g.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => g.move_by(1),
            KeyCode::PageUp => g.move_by(-10),
            KeyCode::PageDown => g.move_by(10),
            KeyCode::Home | KeyCode::Char('g') => g.selected = 0,
            KeyCode::End | KeyCode::Char('G') => g.move_by(isize::MAX),
            KeyCode::Left | KeyCode::Char('h') => g.step(true),
            KeyCode::Right | KeyCode::Char('l') => g.step(false),
            KeyCode::Enter => {
                if let (Some(row), Some(b)) = (g.selected_row(), self.browser.as_mut()) {
                    b.jump_to(row.node);
                    return Flow::Redraw;
                }
            }
            _ => {}
        }
        self.dialog = Some(Dialog::Growth(g));
        Flow::Redraw
    }

    /// Keys in the list of the largest files: move, Enter shows the file in
    /// its folder, `y` copies its path.
    fn largest_key(&mut self, mut l: Box<Largest>, key: KeyEvent) -> Flow {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'L') => return Flow::Redraw,
            KeyCode::Up | KeyCode::Char('k') => l.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => l.move_by(1),
            KeyCode::PageUp => l.move_by(-10),
            KeyCode::PageDown => l.move_by(10),
            KeyCode::Home | KeyCode::Char('g') => l.selected = 0,
            KeyCode::End | KeyCode::Char('G') => l.move_by(isize::MAX),
            KeyCode::Char('y') => {
                if let Some(row) = l.selected_row() {
                    let text = std::ffi::OsStr::from_bytes(&row.path);
                    l.note = Some(match crate::core::desktop::copy_text(text) {
                        Ok(()) => format!("Path copied: {}", crate::ui::display_name(&row.path)),
                        Err(e) => e,
                    });
                }
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if let (Some(row), Some(b)) = (l.selected_row(), self.browser.as_mut()) {
                    b.jump_to(row.node);
                    return Flow::Redraw;
                }
            }
            _ => {}
        }
        self.dialog = Some(Dialog::Largest(l));
        Flow::Redraw
    }

    fn open_suggestions(&mut self) {
        let s = Suggest::open(self.browser.as_ref(), self.opts);
        self.dialog = Some(Dialog::Suggest(Box::new(s)));
    }

    fn suggest_key(&mut self, mut s: Box<Suggest>, key: KeyEvent) -> Flow {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'x') => return Flow::Redraw,
            KeyCode::Up | KeyCode::Char('k') => s.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => s.move_by(1),
            KeyCode::Home | KeyCode::Char('g') => s.selected = 0,
            KeyCode::End | KeyCode::Char('G') => s.move_by(isize::MAX),
            KeyCode::Char('y') => {
                if let Some(it) = s.selected_item() {
                    let (text, what) = match &it.fix {
                        Fix::Command(c) => (std::ffi::OsString::from(c), "Command"),
                        Fix::Trash => (it.path.clone().into_os_string(), "Path"),
                    };
                    s.note = Some(match crate::core::desktop::copy_text(&text) {
                        Ok(()) => format!("{what} copied: {}", text.to_string_lossy()),
                        Err(e) => e,
                    });
                }
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if let Some(it) = s.selected_item().cloned() {
                    self.go_to(&it);
                    return Flow::Redraw;
                }
            }
            _ => {}
        }
        self.dialog = Some(Dialog::Suggest(s));
        Flow::Redraw
    }

    /// Show a suggested folder: in the current list if it was scanned,
    /// otherwise as a new scan.
    fn go_to(&mut self, it: &crate::storage::suggest::Item) {
        let bound = |c| crate::core::keys::show(crate::core::keys::Group::Storage, c);
        let hint = match &it.fix {
            Fix::Trash => format!(
                "{}: {} = move to the trash (asks first)",
                it.label,
                bound("d")
            ),
            Fix::Command(c) => format!(
                "{}: clean up with `{c}` ({}, then y copies it)",
                it.label,
                bound("x")
            ),
        };
        if let Some(b) = self.browser.as_mut() {
            let node = crate::storage::suggest::find(&b.job.lock(), &it.path);
            if let Some(n) = node {
                b.jump_to(n);
                b.message = Some(hint);
                return;
            }
        }
        let opts = Options {
            one_file_system: true,
            ..self.opts
        };
        match scan::open_root(&it.path, &opts) {
            Ok(root) => {
                let mut b = self.new_browser(ScanJob::start(root, opts));
                b.message = Some(hint);
                self.browser = Some(b);
                self.from_disks = true; // q goes back to the disk list
            }
            Err(e) => {
                let msg = format!("Cannot open {}: {e}", it.path.display());
                match self.browser.as_mut() {
                    Some(b) => b.message = Some(msg),
                    None => self.disks.message = Some(msg),
                }
            }
        }
    }

    fn dialog_key(&mut self, key: KeyEvent) -> Flow {
        let mut c = match self.dialog.take() {
            Some(Dialog::Confirm(c)) => c,
            Some(Dialog::Suggest(s)) => return self.suggest_key(s, key),
            Some(Dialog::Dupes(d)) => return self.dupes_key(d, key),
            Some(Dialog::Largest(l)) => return self.largest_key(l, key),
            Some(Dialog::Growth(g)) => return self.growth_key(g, key),
            Some(Dialog::Renames(p)) => return self.renames_key(p, key),
            Some(Dialog::Conflict(c)) => {
                // Only these keys act; every other key changes nothing.
                match key.code {
                    KeyCode::Char('s') => {
                        self.dialog = Some(actions::resolve_conflict(*c, Choice::Skip));
                    }
                    KeyCode::Char('k') => {
                        self.dialog = Some(actions::resolve_conflict(*c, Choice::KeepBoth));
                    }
                    KeyCode::Esc | KeyCode::Char('q') => {
                        self.note("Cancelled: nothing was done.");
                    }
                    _ => {
                        self.dialog = Some(Dialog::Conflict(c));
                        return Flow::Idle;
                    }
                }
                return Flow::Redraw;
            }
            Some(Dialog::Props(mut p)) => {
                match key.code {
                    KeyCode::Char('S') => {
                        p.start_measure();
                        self.dialog = Some(Dialog::Props(p));
                    }
                    // Closing drops it: a running measurement stops.
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | 'I') => {}
                    _ => {
                        self.dialog = Some(Dialog::Props(p));
                        return Flow::Idle;
                    }
                }
                return Flow::Redraw;
            }
            Some(Dialog::Terminal {
                dir,
                program,
                shown,
            }) => {
                match key.code {
                    KeyCode::Char('y') => {
                        let log = crate::core::log::Log::open_default(self.dry_run);
                        self.start_terminal(&dir, &program, &shown, log);
                    }
                    KeyCode::Esc | KeyCode::Char('n' | 'q') => {
                        self.note("Cancelled: nothing was started.");
                    }
                    _ => {
                        self.dialog = Some(Dialog::Terminal {
                            dir,
                            program,
                            shown,
                        });
                        return Flow::Idle;
                    }
                }
                return Flow::Redraw;
            }
            Some(Dialog::Strays(paths)) => {
                match key.code {
                    KeyCode::Char('y') => {
                        let log = crate::core::log::Log::open_default(self.dry_run);
                        let trash = system_trash();
                        self.drop_strays(trash.as_ref(), &paths, log);
                    }
                    KeyCode::Esc | KeyCode::Char('n' | 'q') => {
                        self.note("Cancelled: nothing was removed.");
                    }
                    _ => {
                        self.dialog = Some(Dialog::Strays(paths));
                        return Flow::Idle;
                    }
                }
                return Flow::Redraw;
            }
            Some(Dialog::Pin { dir, on, file }) => {
                match key.code {
                    KeyCode::Char('y') => {
                        let log = crate::core::log::Log::open_default(self.dry_run);
                        self.pin(&dir, on, &file, log);
                    }
                    KeyCode::Esc | KeyCode::Char('n' | 'q') => {
                        self.note("Cancelled: nothing was done.");
                    }
                    _ => {
                        self.dialog = Some(Dialog::Pin { dir, on, file });
                        return Flow::Idle;
                    }
                }
                return Flow::Redraw;
            }
            Some(Dialog::Picker(mut p)) => {
                match p.key(key.code) {
                    Picked::Stay => self.dialog = Some(Dialog::Picker(p)),
                    Picked::Cancel => self.note("Cancelled: nothing was done."),
                    Picked::Chosen(dir) => {
                        self.dialog = Some(actions::confirm_destination(*p, dir));
                    }
                }
                return Flow::Redraw;
            }
            _ => return Flow::Redraw, // a notice closes on any key
        };
        let go = match (c.step, key.code) {
            (1, KeyCode::Char('y')) if actions::confirm_word(c.action).is_some() => {
                c.step = 2;
                self.dialog = Some(Dialog::Confirm(c));
                return Flow::Redraw;
            }
            (1, KeyCode::Char('y')) => true,
            (2, KeyCode::Char(ch)) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                c.typed.push(ch);
                self.dialog = Some(Dialog::Confirm(c));
                return Flow::Redraw;
            }
            (2, KeyCode::Backspace) => {
                c.typed.pop();
                self.dialog = Some(Dialog::Confirm(c));
                return Flow::Redraw;
            }
            (2, KeyCode::Enter) => Some(c.typed.as_str()) == actions::confirm_word(c.action),
            // Any other key cancels.
            _ => false,
        };
        if go {
            self.launch(c);
        } else {
            self.note("Cancelled: nothing was done.");
        }
        Flow::Redraw
    }

    fn launch(&mut self, c: Confirm) {
        // Any new action (also the undo itself) ends what `u` can undo.
        self.undo = None;
        match actions::start(c, self.dry_run) {
            Ok(job) => self.running = Some(job),
            Err(notice) => self.dialog = Some(*notice),
        }
    }

    /// q / Esc in the browser: back to the disk list, or quit.
    fn back(&mut self) -> Flow {
        if !self.from_disks {
            return Flow::Quit;
        }
        self.browser = None; // dropping the job cancels a running scan
        if let Ok(m) = mounts::read_mounts() {
            self.disks.disks = mounts::disks(&m);
            let last = self.disks.disks.len().saturating_sub(1);
            self.disks.selected = self.disks.selected.min(last);
        }
        Flow::Redraw
    }
}

fn search_key(b: &mut Browser, key: KeyEvent) -> Flow {
    match key.code {
        KeyCode::Esc => b.clear_filter(),
        KeyCode::Enter => b.searching = false,
        KeyCode::Backspace => b.search_pop(),
        KeyCode::Up => b.move_by(-1),
        KeyCode::Down => b.move_by(1),
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => b.search_push(c),
        _ => return Flow::Idle,
    }
    Flow::Redraw
}

/// Where the Files view starts: the home folder (tests: `/`, so they never
/// read the user's home).
/// The trash view of this user's trash folders (home and other disks).
/// Tests never read the real ones.
fn open_trash() -> files::views::trash::TrashView {
    use crate::core::trash::Trash;
    use files::views::trash::{TrashView, mount_points};
    let data_home = Trash::data_home(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"));
    let (Some(data_home), false) = (data_home, cfg!(test)) else {
        return TrashView::of(Vec::new());
    };
    let tops = mounts::read_mounts()
        .map(|m| mount_points(&m))
        .unwrap_or_default();
    TrashView::open(&Trash::new(data_home), &tops)
}

/// This user's trash (tests: none, so they never touch the real one).
fn system_trash() -> Option<crate::core::trash::Trash> {
    use crate::core::trash::Trash;
    let data_home = Trash::data_home(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"));
    data_home.filter(|_| !cfg!(test)).map(Trash::new)
}

/// The recent files view, reading `recently-used.xbel` in the background.
/// Tests never read the real one.
fn open_recents() -> files::views::recents::RecentsView {
    use crate::core::{recent, trash::Trash};
    let data_home = Trash::data_home(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"));
    let file = data_home
        .filter(|_| !cfg!(test))
        .map(|d| recent::file_in(&d));
    files::views::recents::RecentsView::open(file)
}

/// The config file `P` writes to. Tests never use the real one.
fn default_config_file() -> Option<PathBuf> {
    let path = crate::core::config::default_path(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    );
    path.filter(|_| !cfg!(test))
}

fn start_folder() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home {
        Some(h) if h.is_absolute() && !cfg!(test) => h,
        _ => PathBuf::from("/"),
    }
}

/// Ctrl+C quits everywhere. In raw mode it arrives as a key, not SIGINT.
fn is_ctrl_c(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        && key.modifiers.contains(KeyModifiers::CONTROL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::tree::{Kind, NewNode, ROOT, Tree};
    use crossterm::event::KeyEventState;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn app(from_disks: bool) -> App {
        let mut t = Tree::new(b"/r", 0, 0);
        let new = |size, kind| NewNode {
            size,
            mtime: 0,
            kind,
            flags: 0,
        };
        let first = t.push_children(
            ROOT,
            &[new(10, Kind::Dir), new(5, Kind::File)],
            [&b"dir"[..], b"file"],
        );
        t.push_children(first, &[new(1, Kind::File)], [&b"inner"[..]]);
        let mut a = App::with_browser(ScanJob::finished(t), Options::default());
        a.from_disks = from_disks;
        a
    }

    #[test]
    fn ctrl_c_always_quits() {
        let mut a = app(true);
        a.help = true;
        let k = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(a.on_key(k), Flow::Quit);
    }

    #[test]
    fn comma_in_storage_opens_settings_in_files() {
        for mut a in [app(false), app(true)] {
            assert_eq!(a.on_key(key(KeyCode::Char(','))), Flow::Redraw);
            assert_eq!(a.screen, Screen::Files);
            assert!(a.files.as_ref().unwrap().settings.is_some());
        }
    }

    #[test]
    fn q_quits_or_goes_back_to_disks() {
        assert_eq!(app(false).on_key(key(KeyCode::Char('q'))), Flow::Quit);
        assert_eq!(app(false).on_key(key(KeyCode::Esc)), Flow::Quit);
        let mut a = app(true);
        assert_eq!(a.on_key(key(KeyCode::Char('q'))), Flow::Redraw);
        assert!(a.browser.is_none());
        assert_eq!(a.on_key(key(KeyCode::Esc)), Flow::Quit);
    }

    #[test]
    fn navigation_keys() {
        let mut a = app(false);
        assert_eq!(a.on_key(key(KeyCode::Right)), Flow::Redraw);
        assert_ne!(a.browser.as_ref().unwrap().dir, ROOT);
        assert_eq!(a.on_key(key(KeyCode::Char('l'))), Flow::Idle, "file");
        assert_eq!(a.on_key(key(KeyCode::Char('h'))), Flow::Redraw);
        assert_eq!(a.on_key(key(KeyCode::Backspace)), Flow::Idle, "at root");
        assert_eq!(a.on_key(key(KeyCode::Char('j'))), Flow::Redraw);
        assert_eq!(a.browser.as_ref().unwrap().selected, 1);
        assert_eq!(a.on_key(key(KeyCode::Char('Z'))), Flow::Idle);
    }

    #[test]
    fn r_scans_the_folder_shown_again_and_the_sizes_above_follow() {
        let t = crate::testdir::TestDir::new();
        t.write("a/old.txt", &[1; 10_000]);
        t.write("b/keep.txt", &[1; 4_000]);
        let opts = Options {
            apparent_size: true,
            ..Options::default()
        };
        let root = scan::open_root(&t.path(""), &opts).unwrap();
        let tree = scan::scan(root, &opts, &scan::Progress::default());
        // A finished job (tests) scans again like this scan did.
        let mut job = ScanJob::finished(tree);
        job.opts = opts;
        let mut a = App::with_browser(job, opts);
        let wait = |a: &mut App| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while a.ticking() && std::time::Instant::now() < end {
                a.tick();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        let size = |a: &App| {
            let b = a.browser.as_ref().unwrap();
            let t = b.job.lock();
            t.node(crate::storage::tree::ROOT).size
        };
        let before = size(&a);
        // Into a/, then changes on disk behind the program's back.
        let b = a.browser.as_mut().unwrap();
        let node = {
            let tree = b.job.lock();
            b.view
                .iter()
                .copied()
                .find(|&n| tree.name(n) == b"a")
                .unwrap()
        };
        b.jump_to(node);
        a.on_key(key(KeyCode::Enter));
        std::fs::remove_file(t.path("a/old.txt")).unwrap();
        t.write("a/new.bin", &[2; 50_000]);
        assert_eq!(a.on_key(key(KeyCode::Char('r'))), Flow::Redraw);
        assert!(a.browser.as_ref().unwrap().busy());
        // While it runs, actions wait.
        a.on_key(key(KeyCode::Char('d')));
        assert!(a.dialog.is_none());
        wait(&mut a);
        let b = a.browser.as_ref().unwrap();
        assert!(!b.busy());
        assert!(
            b.message.as_deref().unwrap().starts_with("Scanned again: "),
            "{:?}",
            b.message
        );
        let names: Vec<Vec<u8>> = {
            let tree = b.job.lock();
            b.view.iter().map(|&n| tree.name(n).to_vec()).collect()
        };
        assert_eq!(names, [b"new.bin".to_vec()]);
        assert_eq!(size(&a), before - 10_000 + 50_000);
        // F5 does the same; Esc stops it and changes nothing.
        assert_eq!(a.on_key(key(KeyCode::F(5))), Flow::Redraw);
        assert!(a.browser.as_ref().unwrap().rescan.is_some());
        a.on_key(key(KeyCode::Esc));
        let b = a.browser.as_ref().unwrap();
        assert!(b.rescan.is_none() && b.message.as_deref().unwrap().starts_with("Stopped"));
        assert_eq!(size(&a), before + 40_000);
        // At the top: a new scan, as it runs.
        a.on_key(key(KeyCode::Backspace));
        t.write("b/more.bin", &[3; 1_000]);
        a.on_key(key(KeyCode::Char('r')));
        wait(&mut a);
        // (A folder's own size may grow with its entries.)
        let now = size(&a);
        assert!(
            now >= before + 41_000 && now <= before + 41_000 + 8192,
            "{now}"
        );
    }

    #[test]
    fn esc_during_a_new_scan_at_the_top_acts_as_during_the_first_scan() {
        let t = crate::testdir::TestDir::new();
        for i in 0..3000 {
            t.write(&format!("d{}/f{i}", i % 30), b"x");
        }
        for from_disks in [true, false] {
            let opts = Options::default();
            let root = scan::open_root(&t.path(""), &opts).unwrap();
            let tree = scan::scan(root, &opts, &scan::Progress::default());
            let mut job = ScanJob::finished(tree);
            job.opts = opts;
            let mut a = App::with_browser(job, opts);
            a.from_disks = from_disks;
            assert_eq!(a.on_key(key(KeyCode::Char('r'))), Flow::Redraw);
            // Started from the disk list: back to it, never quit; started
            // with a folder (no disk list): quit, as during the first scan.
            let flow = a.on_key(key(KeyCode::Esc));
            if from_disks {
                assert_eq!(flow, Flow::Redraw);
                assert!(a.browser.is_none(), "back at the disk list");
            } else {
                assert_eq!(flow, Flow::Quit);
            }
        }
    }

    #[test]
    fn a_finished_scan_is_kept_and_n_shows_what_grew_since() {
        let t = crate::testdir::TestDir::new();
        t.write("data/a/old.bin", &[1; 5_000]);
        let opts = Options {
            apparent_size: true,
            ..Options::default()
        };
        let cache = t.path("cache/cakefs");
        let open = |dry_run: bool, history: bool| {
            let root = scan::open_root(&t.path("data"), &opts).unwrap();
            let tree = scan::scan(root, &opts, &scan::Progress::default());
            let mut job = ScanJob::finished(tree);
            job.opts = opts;
            let mut a = App::with_browser(job, opts);
            a.dry_run = dry_run;
            a.history_dir = history.then(|| cache.clone());
            a
        };
        let settle = |a: &mut App| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            a.tick();
            while a.ticking() && std::time::Instant::now() < end {
                a.tick();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        // Off, or a dry run: nothing written; n says it is off.
        for (dry_run, history) in [(true, true), (false, false)] {
            let mut a = open(dry_run, history);
            settle(&mut a);
            assert!(
                !cache.join("history").exists(),
                "dry {dry_run} history {history}"
            );
        }
        let mut a = open(false, false);
        a.on_key(key(KeyCode::Char('n')));
        assert!(a.dialog.is_none());
        assert!(
            a.browser
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .unwrap()
                .contains("history is off")
        );
        // On: the first scan is kept; n has nothing to compare with yet.
        let mut a = open(false, true);
        settle(&mut a);
        assert!(cache.join("history").exists());
        a.on_key(key(KeyCode::Char('n')));
        settle(&mut a);
        let Some(Dialog::Growth(g)) = &a.dialog else {
            panic!("no growth list");
        };
        assert!(g.compared.is_empty() && g.note.is_none());
        // A later scan (another second): a/ grew; Enter shows it.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        t.write("data/a/new.bin", &[1; 40_000]);
        let mut a = open(false, true);
        settle(&mut a);
        a.on_key(key(KeyCode::Char('n')));
        settle(&mut a);
        let Some(Dialog::Growth(g)) = &a.dialog else {
            panic!("no growth list");
        };
        assert_eq!(g.compared.len(), 1, "its own scan is left out");
        let row = g.selected_row().unwrap();
        assert!(
            row.path.ends_with(b"/data/a") && row.growth >= 40_000,
            "{row:?}"
        );
        a.on_key(key(KeyCode::Enter));
        assert!(a.dialog.is_none());
        let b = a.browser.as_ref().unwrap();
        assert_eq!(b.job.lock().name(b.view[b.selected]), b"a");
    }

    #[test]
    fn l_lists_the_largest_files_after_the_scan_and_enter_shows_one() {
        let t = crate::testdir::TestDir::new();
        t.write("a/small.txt", b"x");
        t.write("a/deep/big.bin", &[7; 300_000]);
        t.write("mid.bin", &[7; 100_000]);
        let opts = Options {
            apparent_size: true,
            ..Options::default()
        };
        let root = scan::open_root(&t.path(""), &opts).unwrap();
        let tree = scan::scan(root, &opts, &scan::Progress::default());
        let mut a = App::with_browser(ScanJob::finished(tree), opts);
        assert_eq!(a.on_key(key(KeyCode::Char('L'))), Flow::Redraw);
        let Some(Dialog::Largest(l)) = &a.dialog else {
            panic!("no list");
        };
        let names: Vec<&[u8]> = l
            .rows
            .iter()
            .map(|r| r.path.rsplit(|&b| b == b'/').next().unwrap())
            .collect();
        assert_eq!(names, [&b"big.bin"[..], b"mid.bin", b"small.txt"]);
        // Down to mid.bin, then Enter: its folder, the cursor on it.
        a.on_key(key(KeyCode::Char('j')));
        a.on_key(key(KeyCode::Enter));
        assert!(a.dialog.is_none());
        let b = a.browser.as_ref().unwrap();
        let tree = b.job.lock();
        let node = b.view[b.selected];
        assert_eq!(tree.name(node), b"mid.bin");
        drop(tree);
        // Esc and L close it.
        for close in [KeyCode::Esc, KeyCode::Char('L')] {
            a.on_key(key(KeyCode::Char('L')));
            assert!(a.dialog.is_some());
            a.on_key(key(close));
            assert!(a.dialog.is_none());
        }
    }

    #[test]
    fn f_compares_after_the_scan_and_d_asks_for_marked_copies_only() {
        let t = crate::testdir::TestDir::new();
        for name in ["d/1.txt", "d/2.txt"] {
            t.write(name, b"same content");
        }
        let opts = Options::default();
        let root = scan::open_root(&t.path(""), &opts).unwrap();
        let tree = scan::scan(root, &opts, &scan::Progress::default());
        let mut a = App::with_browser(ScanJob::finished(tree), opts);
        assert_eq!(a.on_key(key(KeyCode::Char('F'))), Flow::Redraw);
        let wait = |a: &mut App| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while a.ticking() && std::time::Instant::now() < end {
                a.tick();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        wait(&mut a);
        let Some(Dialog::Dupes(d)) = &a.dialog else {
            panic!("no duplicates list");
        };
        assert_eq!(d.groups.len(), 1);
        assert!(!a.ticking(), "done: no more wake-ups");
        // d without marks: a note, nothing asked.
        a.on_key(key(KeyCode::Char('d')));
        let Some(Dialog::Dupes(d)) = &a.dialog else {
            panic!("list closed");
        };
        assert!(d.note.as_deref().unwrap().starts_with("Mark the copies"));
        a.on_key(key(KeyCode::Char(' ')));
        a.on_key(key(KeyCode::Char('d')));
        match &a.dialog {
            Some(Dialog::Confirm(c)) => {
                assert_eq!(c.action, Action::Trash);
                assert!(
                    c.targets
                        .iter()
                        .all(|t| t.stamp.is_some() && t.keep.len() == 1)
                );
                assert!(c.targets.len() + c.refused.len() == 1);
                assert_eq!(c.stays.len(), 1);
            }
            Some(Dialog::Notice { .. }) => {}
            _ => panic!("no trash question"),
        }
        // Esc cancels the question: the list is back, the mark kept.
        a.on_key(key(KeyCode::Esc));
        let Some(Dialog::Dupes(d)) = &a.dialog else {
            panic!("list not back");
        };
        assert_eq!(d.marks.len(), 1);
        // Enter shows the file in the list; F brings the list back.
        a.on_key(key(KeyCode::Enter));
        assert!(a.dialog.is_none());
        assert!(
            a.browser
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .unwrap()
                .starts_with("F: back")
        );
        a.on_key(key(KeyCode::Char('F')));
        assert!(matches!(&a.dialog, Some(Dialog::Dupes(d)) if d.marks.len() == 1));
        // Esc closes it for good: F compares again.
        a.on_key(key(KeyCode::Esc));
        assert!(a.dialog.is_none() && a.dupes.is_none());
    }

    #[test]
    fn idle_app_never_wakes_up() {
        assert_eq!(app(false).wakeup(), None, "finished scan");
        assert_eq!(App::with_disks(Options::default()).wakeup(), None);
    }

    #[test]
    fn tab_switches_views_but_not_in_dialogs_or_search() {
        let mut a = app(false);
        assert_eq!(a.on_key(key(KeyCode::Tab)), Flow::Redraw);
        assert_eq!(a.screen, Screen::Files);
        a.on_key(key(KeyCode::Char('j')));
        assert_eq!(a.browser.as_ref().unwrap().selected, 0, "no Storage keys");
        assert_eq!(a.on_key(key(KeyCode::Tab)), Flow::Redraw);
        assert_eq!(a.screen, Screen::Storage);

        // An open dialog keeps Tab for itself.
        a.on_key(key(KeyCode::Char('x')));
        assert!(a.dialog.is_some());
        a.on_key(key(KeyCode::Tab));
        assert_eq!(a.screen, Screen::Storage);
        a.on_key(key(KeyCode::Esc));
        assert!(a.dialog.is_none());

        // Search mode keeps Tab too.
        a.on_key(key(KeyCode::Char('/')));
        a.on_key(key(KeyCode::Tab));
        assert_eq!(a.screen, Screen::Storage);

        // The disk list switches as well; help closes first.
        let mut d = App::with_disks(Options::default());
        d.help = true;
        d.on_key(key(KeyCode::Tab));
        assert_eq!(d.screen, Screen::Storage, "first key only closes help");
        d.on_key(key(KeyCode::Tab));
        assert_eq!(d.screen, Screen::Files);
    }

    #[test]
    fn jumps_between_storage_and_files() {
        let t = crate::testdir::TestDir::new();
        t.write("dir/sub/file", b"x");
        let mut a = app(false);
        // `f` shows the Storage folder in Files.
        a.on_key(key(KeyCode::Char('f')));
        assert_eq!(a.screen, Screen::Files);
        assert_eq!(a.files.as_ref().unwrap().path, PathBuf::from("/r"));
        // `A` scans the Files folder in Storage.
        a.files.as_mut().unwrap().go(&t.path("dir"), None);
        a.on_key(key(KeyCode::Char('A')));
        assert_eq!(a.screen, Screen::Storage);
        let b = a.browser.as_ref().unwrap();
        assert_eq!(
            &*b.job.lock().path(b.dir),
            t.path("dir").as_os_str().as_bytes()
        );
        // Tab goes back to the same Files folder.
        a.on_key(key(KeyCode::Tab));
        assert_eq!(a.files.as_ref().unwrap().path, t.path("dir"));
        // A folder that cannot be scanned leaves a message in Files.
        a.files.as_mut().unwrap().path = t.path("missing");
        a.on_key(key(KeyCode::Char('A')));
        assert_eq!(a.screen, Screen::Files);
        assert!(
            a.files
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .unwrap()
                .starts_with("Cannot scan")
        );
    }

    /// Run `action` on what Files would act on, with a sandbox engine and
    /// guard (never the real log, trash or home), and finish it like the
    /// event loop does.
    fn files_action(a: &mut App, t: &crate::testdir::TestDir, action: Action, dry_run: bool) {
        use crate::core::delete::Engine;
        use crate::core::log::Log;
        let guard = || Ok(Guard::new(&t.path("home"), vec![]));
        let items = a.files.as_mut().unwrap().action_items();
        let Some(Dialog::Confirm(c)) = actions::confirm_for(items, action, guard(), false) else {
            panic!("expected a confirmation");
        };
        assert!(!c.size_known, "Files does not measure folders");
        for target in &c.targets {
            t.checked(&target.path);
        }
        let log = Log::open(&t.path("state/log"), dry_run).unwrap();
        let engine = Engine::with(log, t.path("data"), guard().unwrap());
        a.action_view = Screen::Files;
        a.running = Some(actions::start_with(engine, c));
        let start = std::time::Instant::now();
        while !a.running.as_ref().unwrap().finished() {
            assert!(start.elapsed().as_secs() < 30, "job never finished");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(a.tick());
        assert!(a.running.is_none());
    }

    #[test]
    fn files_copy_and_move_ask_on_conflicts_and_update_the_list() {
        use crate::core::delete::Engine;
        use crate::core::log::Log;
        let t = crate::testdir::TestDir::new();
        t.write("home/work/a.txt", b"new");
        t.write("home/work/to/a.txt", b"old");
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(t.path("home/work")));
        let f = a.files.as_mut().unwrap();
        f.key(key(KeyCode::Down)); // a.txt
        f.key(key(KeyCode::Down)); // to
        f.key(key(KeyCode::Right)); // open to/
        f.key(key(KeyCode::Up));
        assert_eq!(f.selected_path(), Some(t.path("home/work/a.txt")));
        let guard = || Ok(Guard::new(&t.path("home"), vec![]));
        let run = |a: &mut App, action, choice| {
            let items = a.files.as_mut().unwrap().action_items();
            let Some(Dialog::Picker(p)) = actions::confirm_for(items, action, guard(), false)
            else {
                panic!("expected the folder picker");
            };
            a.dialog = Some(actions::confirm_destination(*p, t.path("home/work/to")));
            assert!(matches!(a.dialog, Some(Dialog::Conflict(_))));
            // Other keys do nothing; the choice goes through the dialog.
            a.on_key(key(KeyCode::Char('y')));
            assert!(matches!(a.dialog, Some(Dialog::Conflict(_))));
            a.on_key(key(KeyCode::Char(choice)));
            let Some(Dialog::Confirm(c)) = a.dialog.take() else {
                panic!("expected the confirmation");
            };
            let log = Log::open(&t.path("state/log"), false).unwrap();
            let engine = Engine::with(log, t.path("data"), guard().unwrap());
            a.action_view = Screen::Files;
            a.running = Some(actions::start_with(engine, c));
            while !a.running.as_ref().unwrap().finished() {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(a.tick());
        };
        // Esc on the question: nothing at all.
        let items = a.files.as_mut().unwrap().action_items();
        let Some(Dialog::Picker(p)) = actions::confirm_for(items, Action::Copy, guard(), false)
        else {
            panic!("expected the folder picker");
        };
        a.dialog = Some(actions::confirm_destination(*p, t.path("home/work/to")));
        a.on_key(key(KeyCode::Esc));
        assert!(a.dialog.is_none() && a.running.is_none());
        // Copy, keep both: a (2).txt appears in the open folder.
        run(&mut a, Action::Copy, 'k');
        assert_eq!(
            std::fs::read(t.path("home/work/to/a (2).txt")).unwrap(),
            b"new"
        );
        assert_eq!(std::fs::read(t.path("home/work/to/a.txt")).unwrap(), b"old");
        let shown = |a: &App| {
            let f = a.files.as_ref().unwrap();
            let l = f.listing.as_ref().unwrap();
            f.view
                .iter()
                .map(|&i| l.path(i as usize))
                .collect::<Vec<_>>()
        };
        assert!(shown(&a).contains(&t.path("home/work/to/a (2).txt")));
        // Move, keep both: the source row goes, a (3).txt arrives.
        run(&mut a, Action::Move, 'k');
        assert!(!t.path("home/work/a.txt").exists());
        assert_eq!(
            std::fs::read(t.path("home/work/to/a (3).txt")).unwrap(),
            b"new"
        );
        let rows = shown(&a);
        assert!(!rows.contains(&t.path("home/work/a.txt")));
        assert!(rows.contains(&t.path("home/work/to/a (3).txt")));
        assert_eq!(std::fs::read(t.path("home/work/to/a.txt")).unwrap(), b"old");
    }

    #[test]
    fn files_r_with_marks_renames_many_after_a_preview() {
        use crate::files::rename_many::Preview;
        let t = crate::testdir::TestDir::new();
        for (name, body) in [
            ("home/work/IMG_1.jpg", &b"1"[..]),
            ("home/work/IMG_2.jpg", b"22"),
            ("home/work/IMG_3.jpg", b"333"),
            ("home/work/sub/IMG_9.jpg", b"9"),
        ] {
            t.write(name, body);
        }
        let work = t.path("home/work");
        let p = |r: &str| t.path(&format!("home/work/{r}"));
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(work.clone()));
        let typed = |a: &mut App, s: &str| {
            for c in s.chars() {
                a.on_key(key(KeyCode::Char(c)));
            }
        };
        let mark = |a: &mut App, names: &[&str]| {
            for n in names {
                select(a, &p(n));
                a.on_key(key(KeyCode::Char(' ')));
            }
        };
        let preview = |a: &mut App| -> Box<Preview> {
            match a.dialog.take() {
                Some(Dialog::Renames(p)) => p,
                _ => panic!("expected the preview, {:?}", message(a)),
            }
        };
        let run = |a: &mut App, pv: &Preview, dry: bool| {
            a.dialog = Some(Dialog::Confirm(actions::confirm_renames(pv)));
            run_open_dialog(a, &t, dry);
        };
        let log = || std::fs::read_to_string(t.path("state/log")).unwrap_or_default();
        // One mark (or none): r is the plain rename prompt.
        mark(&mut a, &["IMG_1.jpg"]);
        a.on_key(key(KeyCode::Char('r')));
        assert!(a.files.as_ref().unwrap().prompt.is_some());
        a.on_key(key(KeyCode::Esc));
        // Two marks in two folders: refused.
        select(&mut a, &p("sub"));
        a.on_key(key(KeyCode::Right));
        mark(&mut a, &["sub/IMG_9.jpg"]);
        a.on_key(key(KeyCode::Char('r')));
        assert!(message(&a).starts_with("Renaming many works within one folder"));
        mark(&mut a, &["sub/IMG_9.jpg"]);
        select(&mut a, &p("sub"));
        a.on_key(key(KeyCode::Left));
        // IMG_1 and IMG_2 (and IMG_1 on the clipboard).
        select(&mut a, &p("IMG_1.jpg"));
        a.on_key(key(KeyCode::Char('C')));
        mark(&mut a, &["IMG_2.jpg"]);
        a.on_key(key(KeyCode::Char('r')));
        let b = a.files.as_ref().unwrap().many.clone().expect("the prompt");
        assert_eq!(b.names.len(), 2);
        a.on_key(key(KeyCode::Enter));
        assert_eq!(
            a.files
                .as_ref()
                .unwrap()
                .many
                .as_ref()
                .unwrap()
                .error
                .as_deref(),
            Some("Type the text to find first.")
        );
        typed(&mut a, "IMG_");
        a.on_key(key(KeyCode::Tab));
        typed(&mut a, "pic{n}-");
        a.on_key(key(KeyCode::Enter));
        let pv = preview(&mut a);
        assert!(pv.ready());
        let news: Vec<_> = pv.lines.iter().map(|l| l.new.clone().unwrap()).collect();
        assert_eq!(news, [b"pic1-1.jpg".to_vec(), b"pic2-2.jpg".to_vec()]);
        // Esc: back to the prompt with the text.
        a.dialog = Some(Dialog::Renames(pv));
        a.on_key(key(KeyCode::Esc));
        assert!(a.dialog.is_none());
        assert_eq!(
            a.files.as_ref().unwrap().many.as_ref().unwrap().find,
            "IMG_"
        );
        a.on_key(key(KeyCode::Enter));
        let pv = preview(&mut a);
        // Dry run: logged as RENAME, nothing changes.
        run(&mut a, &pv, true);
        assert!(p("IMG_1.jpg").exists() && !p("pic1-1.jpg").exists());
        assert!(log().contains("DRY-RUN RENAME PLAN"), "{}", log());
        // For real (y starts it; here the test engine).
        run(&mut a, &pv, false);
        assert_eq!(std::fs::read(p("pic1-1.jpg")).unwrap(), b"1");
        assert_eq!(std::fs::read(p("pic2-2.jpg")).unwrap(), b"22");
        assert!(!p("IMG_1.jpg").exists() && p("IMG_3.jpg").exists());
        assert!(message(&a).contains("2 items renamed"), "{}", message(&a));
        let f = a.files.as_ref().unwrap();
        assert_eq!(f.marked(), 0, "the marks went with the old names");
        let l = f.listing.as_ref().unwrap();
        let shown: Vec<_> = f.view.iter().map(|&i| l.path(i as usize)).collect();
        assert!(shown.contains(&p("pic1-1.jpg")) && !shown.contains(&p("IMG_1.jpg")));
        let clip = f.clip.as_ref().unwrap();
        assert_eq!(clip.items[0].0, p("pic1-1.jpg"), "the clipboard follows");
        assert!(log().contains(" RENAME OK "), "{}", log());
        // u: both names back (logged as RENAME too).
        a.on_key(key(KeyCode::Char('u')));
        run_open_dialog(&mut a, &t, false);
        assert!(p("IMG_1.jpg").exists() && p("IMG_2.jpg").exists());
        assert!(!p("pic1-1.jpg").exists());
        assert_eq!(log().matches("Z RENAME OK ").count(), 4, "{}", log());
        // A clash: nothing can be renamed, y does nothing.
        mark(&mut a, &["IMG_1.jpg", "IMG_2.jpg"]);
        a.on_key(key(KeyCode::Char('r')));
        typed(&mut a, "1");
        a.on_key(key(KeyCode::Tab));
        typed(&mut a, "3");
        a.on_key(key(KeyCode::Enter));
        a.on_key(key(KeyCode::Char('y')));
        let pv = preview(&mut a);
        assert!(!pv.ready());
        assert_eq!(pv.lines[0].why.as_deref(), Some("IMG_3.jpg already exists"));
        // Changed between the preview and y: refused by the engine.
        a.dialog = Some(Dialog::Renames(pv));
        a.on_key(key(KeyCode::Esc));
        a.on_key(key(KeyCode::Esc));
        a.on_key(key(KeyCode::Char('r')));
        typed(&mut a, "IMG");
        a.on_key(key(KeyCode::Tab));
        typed(&mut a, "x");
        a.on_key(key(KeyCode::Enter));
        let pv = preview(&mut a);
        assert!(pv.ready());
        std::fs::remove_file(p("IMG_1.jpg")).unwrap();
        t.write("home/work/IMG_1.jpg", b"1");
        t.write("home/work/IMG_2.jpg", b"22, longer");
        run(&mut a, &pv, false);
        assert!(p("IMG_1.jpg").exists() && p("IMG_2.jpg").exists());
        assert!(!p("x_1.jpg").exists() && !p("x_2.jpg").exists());
        let why = match &a.dialog {
            Some(Dialog::Notice { lines, .. }) => lines.join("\n"),
            _ => String::new(),
        };
        assert!(why.contains("IMG_2.jpg: changed since previewed"), "{why}");
        assert!(why.contains("IMG_1.jpg: it changed or is gone"), "{why}");
        a.dialog = None;
        // The numbers follow the order shown: reversed, IMG_2 comes first.
        a.on_key(key(KeyCode::Char('S')));
        let f = a.files.as_mut().unwrap();
        let l = f.listing.as_ref().unwrap();
        let order: Vec<_> = f.view.iter().map(|&i| l.path(i as usize)).collect();
        let first = order.iter().position(|x| *x == p("IMG_1.jpg")).unwrap();
        let second = order.iter().position(|x| *x == p("IMG_2.jpg")).unwrap();
        a.on_key(key(KeyCode::Char('r')));
        typed(&mut a, "IMG_");
        a.on_key(key(KeyCode::Tab));
        typed(&mut a, "{n}");
        a.on_key(key(KeyCode::Enter));
        let pv = preview(&mut a);
        let one = pv.lines.iter().find(|l| *l.old == *b"IMG_1.jpg").unwrap();
        let want: &[u8] = if first < second { b"11.jpg" } else { b"21.jpg" };
        assert_eq!(one.new.as_deref(), Some(want));
        assert_ne!(first < second, pv.lines[0].old.as_ref() == b"IMG_2.jpg");
        // y in a ready preview starts the job (the test build has no log).
        a.dialog = Some(Dialog::Renames(pv));
        a.on_key(key(KeyCode::Char('y')));
        assert!(matches!(a.dialog, Some(Dialog::Notice { .. })));
        assert!(p("IMG_1.jpg").exists() && p("IMG_2.jpg").exists());
    }

    #[test]
    fn files_clipboard_copies_cuts_and_pastes_with_the_usual_checks() {
        let t = crate::testdir::TestDir::new();
        for (name, body) in [
            ("home/work/a.txt", &b"A"[..]),
            ("home/work/b.txt", b"B"),
            ("home/work/c.txt", b"C"),
            ("home/work/d.txt", b"D"),
            ("home/work/dir/sub/inner.txt", b"I"),
            ("home/to/a.txt", b"old"),
        ] {
            t.write(name, body);
        }
        let (work, to) = (t.path("home/work"), t.path("home/to"));
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(work.clone()));
        let go = |a: &mut App, dir: &std::path::Path| a.files.as_mut().unwrap().go(dir, None);
        let clip_len = |a: &App| {
            a.files
                .as_ref()
                .unwrap()
                .clip
                .as_ref()
                .map(|c| c.items.len())
        };
        let message = |a: &App| {
            a.files
                .as_ref()
                .unwrap()
                .message
                .clone()
                .unwrap_or_default()
        };
        let refusal = |a: &App| match &a.dialog {
            Some(Dialog::Notice { lines, .. }) => lines.join("\n"),
            Some(Dialog::Confirm(c)) => c.refused.join("\n"),
            _ => String::new(),
        };
        // v with nothing on the clipboard.
        a.on_key(key(KeyCode::Char('v')));
        assert!(a.dialog.is_none() && message(&a).starts_with("The clipboard is empty"));
        // C: nothing changes on disk; v in another folder asks first.
        select(&mut a, &t.path("home/work/a.txt"));
        a.on_key(key(KeyCode::Char('C')));
        assert_eq!(clip_len(&a), Some(1));
        assert!(message(&a).starts_with("Clipboard: 1 item to copy"));
        go(&mut a, &to);
        a.on_key(key(KeyCode::Char('v')));
        assert!(
            matches!(a.dialog, Some(Dialog::Conflict(_))),
            "a.txt is there"
        );
        a.on_key(key(KeyCode::Char('s'))); // skip: nothing left to do
        assert!(!matches!(a.dialog, Some(Dialog::Confirm(_))));
        a.dialog = None;
        a.on_key(key(KeyCode::Char('v')));
        a.on_key(key(KeyCode::Char('k'))); // keep both
        run_open_dialog(&mut a, &t, false);
        assert_eq!(std::fs::read(t.path("home/to/a (2).txt")).unwrap(), b"A");
        assert_eq!(std::fs::read(t.path("home/to/a.txt")).unwrap(), b"old");
        assert!(t.path("home/work/a.txt").exists());
        assert_eq!(clip_len(&a), Some(1), "a copy keeps the clipboard");
        // Copy into the same folder: the conflict, keep both = a new name.
        go(&mut a, &work);
        a.on_key(key(KeyCode::Char('v')));
        a.on_key(key(KeyCode::Char('k')));
        run_open_dialog(&mut a, &t, false);
        assert_eq!(std::fs::read(t.path("home/work/a (2).txt")).unwrap(), b"A");
        // A file changed after C: refused when pasting.
        select(&mut a, &t.path("home/work/b.txt"));
        a.on_key(key(KeyCode::Char('C')));
        t.write("home/work/b.txt", b"B, changed");
        go(&mut a, &to);
        a.on_key(key(KeyCode::Char('v')));
        assert!(
            refusal(&a).contains("b.txt: changed since copied"),
            "{}",
            refusal(&a)
        );
        a.dialog = None;
        // Replaced between the question and y: the engine refuses it.
        go(&mut a, &work);
        select(&mut a, &t.path("home/work/c.txt"));
        a.on_key(key(KeyCode::Char('C')));
        go(&mut a, &to);
        a.on_key(key(KeyCode::Char('v')));
        assert!(matches!(a.dialog, Some(Dialog::Confirm(_))));
        std::fs::remove_file(t.path("home/work/c.txt")).unwrap();
        t.write("home/work/c.txt", b"C");
        run_open_dialog(&mut a, &t, false);
        assert!(!t.path("home/to/c.txt").exists());
        assert!(
            refusal(&a).contains("changed since copied"),
            "{}",
            refusal(&a)
        );
        a.dialog = None;
        // A folder into itself or its subfolder: refused. New entries in
        // it do not matter (a folder counts by device and inode).
        go(&mut a, &work);
        select(&mut a, &t.path("home/work/dir"));
        a.on_key(key(KeyCode::Char('C')));
        t.write("home/work/dir/new.txt", b"N");
        for into in [t.path("home/work/dir"), t.path("home/work/dir/sub")] {
            go(&mut a, &into);
            a.on_key(key(KeyCode::Char('v')));
            assert!(
                refusal(&a).contains("dir: a folder cannot go into itself"),
                "{}",
                refusal(&a)
            );
            a.dialog = None;
        }
        go(&mut a, &to);
        a.on_key(key(KeyCode::Char('v')));
        run_open_dialog(&mut a, &t, false);
        assert!(t.path("home/to/dir/new.txt").exists());
        // M: a move into its own folder is refused; dry run moves nothing
        // and keeps the clipboard; a real move empties it.
        go(&mut a, &work);
        select(&mut a, &t.path("home/work/d.txt"));
        a.on_key(key(KeyCode::Char('M')));
        assert!(message(&a).starts_with("Clipboard: 1 item to move"));
        a.on_key(key(KeyCode::Char('v')));
        assert!(
            refusal(&a).contains("d.txt: already in this folder"),
            "{}",
            refusal(&a)
        );
        a.dialog = None;
        go(&mut a, &to);
        a.on_key(key(KeyCode::Char('v')));
        run_open_dialog(&mut a, &t, true);
        assert!(t.path("home/work/d.txt").exists() && !t.path("home/to/d.txt").exists());
        assert_eq!(clip_len(&a), Some(1), "dry run: still on the clipboard");
        a.on_key(key(KeyCode::Char('v')));
        run_open_dialog(&mut a, &t, false);
        assert!(!t.path("home/work/d.txt").exists() && t.path("home/to/d.txt").exists());
        assert_eq!(clip_len(&a), None, "moved: off the clipboard");
        // u moves it back.
        a.on_key(key(KeyCode::Char('u')));
        run_open_dialog(&mut a, &t, false);
        assert!(t.path("home/work/d.txt").exists() && !t.path("home/to/d.txt").exists());
        // v in another view: one line, nothing else.
        a.files.as_mut().unwrap().pinned = Some(Default::default());
        a.on_key(key(KeyCode::Char('v')));
        assert!(a.dialog.is_none() && message(&a).starts_with("v pastes into a folder"));
    }

    /// Run the confirmation that is open (after `u`, or a conflict answer)
    /// with a sandbox engine, like the event loop does.
    fn run_open_dialog(a: &mut App, t: &crate::testdir::TestDir, dry_run: bool) {
        use crate::core::delete::Engine;
        use crate::core::log::Log;
        let Some(Dialog::Confirm(c)) = a.dialog.take() else {
            panic!("expected a confirmation");
        };
        let log = Log::open(&t.path("state/log"), dry_run).unwrap();
        let guard = Guard::new(&t.path("home"), vec![]);
        a.undo = None; // what launch() does
        a.running = Some(actions::start_with(
            Engine::with(log, t.path("data"), guard),
            c,
        ));
        while !a.running.as_ref().unwrap().finished() {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(a.tick());
    }

    fn select(a: &mut App, path: &std::path::Path) {
        let f = a.files.as_mut().unwrap();
        f.key(key(KeyCode::Char('g')));
        for _ in 0..20 {
            if f.selected_path().as_deref() == Some(path) {
                return;
            }
            f.key(key(KeyCode::Down));
        }
        let l = f.listing.as_ref().unwrap();
        let shown: Vec<_> = f.view.iter().map(|&i| l.path(i as usize)).collect();
        panic!(
            "{} not in the list {shown:?} {:?}",
            path.display(),
            f.message
        );
    }

    fn message(a: &App) -> String {
        a.files
            .as_ref()
            .unwrap()
            .message
            .clone()
            .unwrap_or_default()
    }

    #[test]
    fn files_undo_puts_trash_renames_and_moves_back() {
        let t = crate::testdir::TestDir::new();
        t.write("home/work/a.txt", b"old a");
        t.write("home/work/b.txt", b"b");
        std::fs::create_dir_all(t.path("home/work/to")).unwrap();
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(t.path("home/work")));
        let p = |r: &str| t.path(r);
        a.on_key(key(KeyCode::Char('u')));
        assert_eq!(message(&a), "Nothing to undo.");
        // Trash, then u: back in place, out of the trash, in the list.
        select(&mut a, &p("home/work/a.txt"));
        files_action(&mut a, &t, Action::Trash, false);
        assert!(!p("home/work/a.txt").exists());
        a.on_key(key(KeyCode::Char('u')));
        run_open_dialog(&mut a, &t, false);
        assert_eq!(std::fs::read(p("home/work/a.txt")).unwrap(), b"old a");
        assert_eq!(std::fs::read_dir(p("data/Trash/files")).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(p("data/Trash/info")).unwrap().count(), 0);
        assert!(
            message(&a).contains("restored from the trash"),
            "{}",
            message(&a)
        );
        select(&mut a, &p("home/work/a.txt"));
        // Nothing is undone twice.
        a.on_key(key(KeyCode::Char('u')));
        assert_eq!(message(&a), "Nothing to undo.");
        // Rename b.txt -> c.txt, then u.
        select(&mut a, &p("home/work/b.txt"));
        a.on_key(key(KeyCode::Char('r')));
        let f = a.files.as_mut().unwrap();
        f.prompt.as_mut().unwrap().text = "c.txt".into();
        let files::Flow::Edit(req) = f.key(key(KeyCode::Enter)) else {
            panic!("expected an edit");
        };
        let log = crate::core::log::Log::open(&p("state/log"), false);
        a.edit_files(req, log, Ok(Guard::new(&p("home"), vec![])));
        assert!(p("home/work/c.txt").exists());
        a.on_key(key(KeyCode::Char('u')));
        run_open_dialog(&mut a, &t, false);
        assert!(p("home/work/b.txt").exists() && !p("home/work/c.txt").exists());
        assert!(message(&a).contains("moved back"), "{}", message(&a));
        // Move a.txt into to/, then u.
        select(&mut a, &p("home/work/a.txt"));
        let items = a.files.as_mut().unwrap().action_items();
        let guard = || Ok(Guard::new(&p("home"), vec![]));
        let Some(Dialog::Picker(pk)) = actions::confirm_for(items, Action::Move, guard(), false)
        else {
            panic!("expected the picker");
        };
        a.dialog = Some(actions::confirm_destination(*pk, p("home/work/to")));
        run_open_dialog(&mut a, &t, false);
        assert!(p("home/work/to/a.txt").exists());
        a.on_key(key(KeyCode::Char('u')));
        run_open_dialog(&mut a, &t, false);
        assert_eq!(std::fs::read(p("home/work/a.txt")).unwrap(), b"old a");
        assert!(!p("home/work/to/a.txt").exists());
        // The old place is taken again: ask; keep both restores as a (2).txt.
        select(&mut a, &p("home/work/a.txt"));
        files_action(&mut a, &t, Action::Trash, false);
        t.write("home/work/a.txt", b"new a");
        a.on_key(key(KeyCode::Char('u')));
        assert!(matches!(a.dialog, Some(Dialog::Conflict(_))));
        a.on_key(key(KeyCode::Char('k')));
        run_open_dialog(&mut a, &t, false);
        assert_eq!(std::fs::read(p("home/work/a.txt")).unwrap(), b"new a");
        assert_eq!(std::fs::read(p("home/work/a (2).txt")).unwrap(), b"old a");
        // Changed since the action: refused, nothing touched.
        select(&mut a, &p("home/work/b.txt"));
        files_action(&mut a, &t, Action::Trash, false);
        let trashed = p("data/Trash/files/b.txt");
        std::fs::remove_file(&trashed).unwrap();
        std::fs::write(&trashed, b"swapped").unwrap();
        a.on_key(key(KeyCode::Char('u')));
        run_open_dialog(&mut a, &t, false);
        assert!(!p("home/work/b.txt").exists());
        assert_eq!(std::fs::read(&trashed).unwrap(), b"swapped");
        let Some(Dialog::Notice { lines, .. }) = &a.dialog else {
            panic!("expected the refusal");
        };
        assert!(lines.join(" ").contains("changed or is gone"), "{lines:?}");
        a.dialog = None;
        // A new action ends what can be undone.
        select(&mut a, &p("home/work/a (2).txt"));
        files_action(&mut a, &t, Action::Trash, false);
        assert!(a.undo.is_some());
        a.undo = None; // what launching the copy does (launch())
        a.on_key(key(KeyCode::Char('u')));
        assert_eq!(message(&a), "Nothing to undo.");
        let log = std::fs::read_to_string(p("state/log")).unwrap();
        assert!(
            log.contains("RESTORE PLAN") && log.contains("RESTORE OK"),
            "{log}"
        );
    }

    fn trash_view(a: &mut App, t: &crate::testdir::TestDir) {
        use crate::core::trash::Trash;
        use crate::files::views::trash::TrashView;
        let v = TrashView::open(&Trash::new(t.path("data")), &[]);
        a.files.as_mut().unwrap().trash = Some(v);
    }

    /// `R`, `D` or `E` in the trash view up to the question, with a
    /// sandbox guard (what `Flow::TrashAct` does with the system guard).
    fn trash_key(a: &mut App, t: &crate::testdir::TestDir, c: char) {
        let f = a.files.as_mut().unwrap();
        let files::Flow::TrashAct(action, all) = f.key(key(KeyCode::Char(c))) else {
            panic!("expected a trash action");
        };
        let (items, refused) = f.trash.as_mut().unwrap().targets(action, all);
        let guard = Ok(Guard::new(&t.path("home"), vec![]));
        a.action_view = Screen::Files;
        a.dialog = actions::confirm_trash(action, items, refused, guard);
    }

    fn trash_names(a: &App) -> Vec<String> {
        let v = a.files.as_ref().unwrap().trash.as_ref().unwrap();
        v.rows
            .iter()
            .map(|r| String::from_utf8_lossy(&r.name).into_owned())
            .collect()
    }

    fn notice_text(a: &App) -> String {
        match &a.dialog {
            Some(Dialog::Notice { lines, .. }) => lines.join(" "),
            _ => panic!("expected a notice"),
        }
    }

    #[test]
    fn p_asks_then_pins_and_unpins_in_the_config_file() {
        let t = crate::testdir::TestDir::new();
        std::fs::create_dir_all(t.path("home/Data")).unwrap();
        let file = t.path("home/.config/cakefs/config");
        let log = || crate::core::log::Log::open(&t.path("state/log"), false);
        let mut a = App::with_disks(Options::default());
        a.config_file = Some(file.clone());
        a.show_files(Some(t.path("home/Data")));
        // Esc: nothing written, nothing created.
        a.on_key(key(KeyCode::Char('P')));
        let Some(Dialog::Pin { dir, on: true, .. }) = &a.dialog else {
            panic!("expected the pin question");
        };
        assert_eq!(dir, &t.path("home/Data"));
        a.on_key(key(KeyCode::Char('x')));
        assert!(
            matches!(a.dialog, Some(Dialog::Pin { .. })),
            "other keys wait"
        );
        a.on_key(key(KeyCode::Esc));
        assert!(a.dialog.is_none() && !t.path("home/.config").exists());
        // y (with a test log): pinned, in the sidebar list.
        a.on_key(key(KeyCode::Char('P')));
        let Some(Dialog::Pin { dir, on, file }) = a.dialog.take() else {
            panic!("expected the pin question");
        };
        a.pin(&dir, on, &file, log());
        assert!(message(&a).starts_with("Pinned"), "{}", message(&a));
        let pins = |a: &App| -> Vec<PathBuf> {
            let f = a.files.as_ref().unwrap();
            f.pins.rows.iter().map(|p| p.path.clone()).collect()
        };
        assert_eq!(pins(&a), [t.path("home/Data")]);
        // P again: the question is to unpin.
        a.on_key(key(KeyCode::Char('P')));
        let Some(Dialog::Pin {
            dir,
            on: false,
            file,
        }) = a.dialog.take()
        else {
            panic!("expected the unpin question");
        };
        a.pin(&dir, false, &file, log());
        assert!(pins(&a).is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "");
        // A refusal is shown, not hidden.
        a.pin(&t.path("home/none"), true, &file, log());
        assert!(matches!(a.dialog, Some(Dialog::Notice { .. })));
        // Without a config place: a message, no question.
        a.dialog = None;
        a.config_file = None;
        a.on_key(key(KeyCode::Char('P')));
        assert!(a.dialog.is_none() && message(&a).contains("no place"));
    }

    #[test]
    fn the_menu_asks_the_same_question_as_the_key_and_never_confirms() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use ratatui::layout::Rect;
        let t = crate::testdir::TestDir::new();
        t.write("home/top/a.txt", b"x");
        t.write("home/top/b.txt", b"x");
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(t.path("home/top")));
        let drawn = |a: &mut App| {
            let f = a.files.as_mut().unwrap();
            f.hits = files::Hits {
                bar: Vec::new(),
                valid: true,
                list: Some(files::ListHit {
                    area: Rect::new(0, 0, 40, 6),
                    len: 2,
                    selected: 0,
                    offset: 0,
                    boxed: false,
                }),
                side: None,
            };
            if let Some(m) = f.menu.as_mut() {
                m.drawn = m.rect(Rect::new(0, 0, 80, 23));
            }
        };
        let at = |kind, column, row| MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        let now = std::time::Instant::now();
        let right = MouseEventKind::Down(MouseButton::Right);
        let left = MouseEventKind::Down(MouseButton::Left);
        // Right on b.txt: selected, its menu opens.
        drawn(&mut a);
        assert_eq!(a.on_mouse(at(right, 2, 1), now), Flow::Redraw);
        assert_eq!(a.files.as_ref().unwrap().selected, 1);
        drawn(&mut a);
        let m = a.files.as_ref().unwrap().menu.clone().expect("the menu");
        let trash = m
            .items
            .iter()
            .position(|i| i.label == "Move to trash")
            .unwrap();
        // A click outside the menu only closes it.
        assert_eq!(a.on_mouse(at(left, 79, 22), now), Flow::Redraw);
        assert!(a.files.as_ref().unwrap().menu.is_none() && a.dialog.is_none());
        // Move to trash: the same question as d, and nothing confirmed.
        drawn(&mut a);
        a.on_mouse(at(right, 2, 1), now);
        drawn(&mut a);
        let r = a.files.as_ref().unwrap().menu.as_ref().unwrap().drawn;
        let line = r.y + 1 + trash as u16;
        a.on_mouse(at(left, r.x + 2, line), now);
        let by_menu = match a.dialog.take() {
            Some(Dialog::Confirm(c)) => c,
            _ => panic!("expected the trash question"),
        };
        assert!(t.path("home/top/b.txt").exists());
        a.on_key(key(KeyCode::Char('d')));
        let by_key = match a.dialog.take() {
            Some(Dialog::Confirm(c)) => c,
            _ => panic!("expected the trash question"),
        };
        assert_eq!(by_menu.action, by_key.action);
        let paths =
            |c: &actions::Confirm| c.targets.iter().map(|t| t.path.clone()).collect::<Vec<_>>();
        assert_eq!(paths(&by_menu), paths(&by_key));
        assert_eq!(paths(&by_menu), [t.path("home/top/b.txt")]);
        // While a dialog is open the mouse opens no menu.
        a.dialog = Some(Dialog::Confirm(by_key));
        drawn(&mut a);
        assert_eq!(a.on_mouse(at(right, 2, 0), now), Flow::Idle);
        assert!(a.files.as_ref().unwrap().menu.is_none());
        assert!(t.path("home/top/b.txt").exists());
    }

    #[test]
    fn moved_keys_ask_the_same_question_and_text_fields_keep_every_key() {
        let t = crate::testdir::TestDir::new();
        t.write("home/top/a.txt", b"x");
        let (c, p) = crate::core::config::parse("key.trash = x\nkey.new-folder = C-n\n");
        // x is clean-up in Storage: there the trash keeps d.
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].ends_with("in Storage; trash keeps d there"), "{p:?}");
        let mut a = App::with_disks(Options::default());
        a.configure(&c, None);
        a.show_files(Some(t.path("home/top")));
        // The old key does nothing, the new one asks the trash question.
        assert_eq!(a.on_key(key(KeyCode::Char('d'))), Flow::Idle);
        assert!(a.dialog.is_none());
        a.on_key(key(KeyCode::Char('x')));
        match a.dialog.take() {
            Some(Dialog::Confirm(c)) => {
                assert_eq!(c.action, Action::Trash);
                assert_eq!(c.targets[0].path, t.path("home/top/a.txt"));
            }
            _ => panic!("expected the trash question"),
        }
        assert!(t.path("home/top/a.txt").exists());
        // A dialog keeps y and Esc; a text field keeps d and x.
        a.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
        assert!(a.files.as_ref().unwrap().prompt.is_some(), "the n prompt");
        for c in "dx".chars() {
            a.on_key(key(KeyCode::Char(c)));
        }
        let typed = match &a.files.as_ref().unwrap().prompt {
            Some(p) => p.text.clone(),
            None => String::new(),
        };
        assert_eq!(typed, "dx");
        a.on_key(key(KeyCode::Esc));
        // Help and the status bar show the new key.
        assert_eq!(
            crate::core::keys::show(crate::core::keys::Group::Files, "d"),
            "x"
        );
        crate::core::keys::set_current(crate::core::keys::Keymap::default());
    }

    #[test]
    fn the_keys_screen_takes_a_key_untranslated_and_saves_it_in_the_config() {
        let t = crate::testdir::TestDir::new();
        t.write("home/top/a.txt", b"x");
        let file = t.path("home/.config/cakefs/config");
        t.write("home/.config/cakefs/config", b"# mine\nkey.trash = x\n");
        let (config, _) = crate::core::config::load_from(&file);
        let log = |dry| crate::core::log::Log::open(&t.path("state/log"), dry);
        let mut a = App::with_disks(Options::default());
        a.configure(&config, None);
        a.config_file = Some(file.clone());
        a.show_files(Some(t.path("home/top")));
        // `,`, the last row, Enter: the Keys screen.
        a.on_key(key(KeyCode::Char(',')));
        a.on_key(key(KeyCode::Char('G')));
        a.on_key(key(KeyCode::Enter));
        let keys_view = |a: &App| {
            a.files
                .as_ref()
                .unwrap()
                .settings
                .as_ref()
                .unwrap()
                .keys
                .as_ref()
                .map(|k| k.state.clone())
        };
        assert_eq!(keys_view(&a), Some(files::views::keys::State::List));
        // The undo row; Enter; then x: not translated to d, x is taken by
        // the trash, so the swap question comes.
        let undo = crate::core::keys::all_actions()
            .iter()
            .position(|a| a.0 == "undo")
            .unwrap();
        for _ in 0..undo {
            a.on_key(key(KeyCode::Char('j')));
        }
        a.on_key(key(KeyCode::Enter));
        a.on_key(key(KeyCode::Char('x')));
        assert!(matches!(
            keys_view(&a),
            Some(files::views::keys::State::Swap { .. })
        ));
        // The swap goes to the app: checked, saved, used.
        let f = a.files.as_mut().unwrap();
        let edit = match f.key(key(KeyCode::Char('s'))) {
            files::Flow::Keys(e) => e,
            other => panic!("{other:?}"),
        };
        a.change_keys(&edit, log(true));
        assert!(
            message(&a).starts_with("DRY-RUN: not saved; key.undo = x; key.trash = u"),
            "{}",
            message(&a)
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# mine\nkey.trash = x\n"
        );
        a.change_keys(&edit, log(false));
        assert_eq!(message(&a), "Saved: key.undo = x; key.trash = u");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# mine\nkey.trash = u\nkey.undo = x\n"
        );
        use crate::core::keys::Group;
        let k = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert_eq!(
            crate::core::keys::with(|m| m.translate(Group::Files, k('x'))),
            Some(k('u'))
        );
        assert_eq!(
            crate::core::keys::with(|m| m.translate(Group::Files, k('u'))),
            Some(k('d'))
        );
        assert_eq!(
            crate::core::keys::with(|m| m.translate(Group::Files, k('d'))),
            None
        );
        // A change that takes a key silently is refused, nothing written.
        let bad = crate::core::keys::KeyEdit {
            changes: vec![(
                "trash".to_owned(),
                Some(vec![crate::core::keys::Press::plain('i')]),
            )],
            all: false,
        };
        a.change_keys(&bad, log(false));
        assert!(
            message(&a).starts_with("Not changed: key.trash = i: i is already Invert the marks"),
            "{}",
            message(&a)
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# mine\nkey.trash = u\nkey.undo = x\n"
        );
        // Reset all: the line goes, the comment stays.
        let all = crate::core::keys::KeyEdit {
            changes: Vec::new(),
            all: true,
        };
        a.change_keys(&all, log(false));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "# mine\n");
        assert!(crate::core::keys::with(|m| m.lines.is_empty()));
        crate::core::keys::set_current(crate::core::keys::Keymap::default());
    }

    #[test]
    fn typed_and_stepped_settings_are_saved_and_used_and_problems_are_shown() {
        let t = crate::testdir::TestDir::new();
        t.write("home/top/b.txt", b"x");
        t.write("home/top/a/x", b"x");
        let file = t.path("home/.config/cakefs/config");
        t.write(
            "home/.config/cakefs/config",
            b"terminal = kitty\nnope = 1\nkey.zzz = q\n",
        );
        let (config, msg) = crate::core::config::load_from(&file);
        assert_eq!(
            msg.as_deref(),
            Some(
                "Config file: line 2: unknown key 'nope' (and 1 more: Settings, Config file); \
                 the defaults apply there"
            )
        );
        let log = |dry| crate::core::log::Log::open(&t.path("state/log"), dry);
        let mut a = App::with_disks(Options::default());
        a.configure(&config, None);
        a.config_file = Some(file.clone());
        a.show_files(Some(t.path("home/top")));
        a.on_key(key(KeyCode::Char(',')));
        // The problems row: both lines in a notice.
        a.on_key(key(KeyCode::Char('G')));
        a.on_key(key(KeyCode::Char('k')));
        let flow = a.files.as_mut().unwrap().key(key(KeyCode::Enter));
        let lines = match flow {
            files::Flow::Problems(l) => l,
            other => panic!("{other:?}"),
        };
        assert_eq!(lines.len(), 2);
        assert!(
            lines[1].starts_with("line 3: unknown action 'key.zzz'"),
            "{lines:?}"
        );
        // The start folder, typed: saved as written, used at the next start.
        let start = t.path("home/top/a").display().to_string();
        a.change_text(
            crate::core::config::Text::Start,
            Some(start.clone()),
            log(false),
        );
        assert_eq!(message(&a), format!("Saved: start = {start}"));
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .ends_with(&format!("start = {start}\n"))
        );
        // The terminal back to automatic: its line goes.
        a.change_text(crate::core::config::Text::Terminal, None, log(false));
        assert_eq!(a.terminal, None);
        assert!(!std::fs::read_to_string(&file).unwrap().contains("terminal"));
        // Steps used at once: folders first, decimal units.
        a.change_setting(Setting::DirsFirst(true), log(false));
        let f = a.files.as_ref().unwrap();
        assert!(f.sorting.dirs_first);
        a.change_setting(
            Setting::Units(crate::core::prefs::Units::Decimal),
            log(false),
        );
        assert_eq!(crate::ui::format_size(1500), "1.5 kB");
        crate::core::prefs::set_current(crate::core::prefs::Prefs::default());
        // A new start: Files opens the start folder; a missing one says so.
        let (config, _) = crate::core::config::load_from(&file);
        let mut b = App::with_disks(Options::default());
        b.configure(&config, None);
        b.show_files(None);
        assert_eq!(b.files.as_ref().unwrap().path, t.path("home/top/a"));
        std::fs::remove_file(t.path("home/top/a/x")).unwrap();
        std::fs::remove_dir(t.path("home/top/a")).unwrap();
        let mut c = App::with_disks(Options::default());
        c.configure(&config, None);
        c.show_files(None);
        assert!(
            message(&c).starts_with("The start folder "),
            "{}",
            message(&c)
        );
        crate::core::prefs::set_current(crate::core::prefs::Prefs::default());
    }

    #[test]
    fn a_missing_start_folder_and_a_config_problem_are_both_shown() {
        let t = crate::testdir::TestDir::new();
        let file = t.path("home/.config/cakefs/config");
        let gone = t.path("home/gone");
        t.write(
            "home/.config/cakefs/config",
            format!("start = {}\nnope = 1\n", gone.display()).as_bytes(),
        );
        let (config, msg) = crate::core::config::load_from(&file);
        let msg = msg.unwrap();
        let mut a = App::with_disks(Options::default());
        a.configure(&config, None);
        a.show_files(None);
        // As the start does it: the config message after the start folder's.
        a.add_files_message(&msg);
        let shown = message(&a);
        let start = format!(
            "The start folder {} is not there: the home folder is shown.",
            gone.display()
        );
        assert_eq!(shown, format!("{start} · {msg}"));
        assert!(
            msg.starts_with("Config file: line 2: unknown key 'nope'"),
            "{msg}"
        );
        // One message alone stays as it is.
        let mut b = App::with_disks(Options::default());
        b.show_files(Some(t.path("home")));
        b.add_files_message(&msg);
        assert_eq!(message(&b), msg);
    }

    #[test]
    fn the_mouse_only_selects_and_opens_and_waits_for_a_frame() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use ratatui::layout::Rect;
        let t = crate::testdir::TestDir::new();
        t.write("home/top/a.txt", b"x");
        t.write("home/top/b.txt", b"x");
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(t.path("home/top")));
        let ev = |kind, modifiers| MouseEvent {
            kind,
            column: 2,
            row: 1,
            modifiers,
        };
        let click = ev(MouseEventKind::Down(MouseButton::Left), KeyModifiers::NONE);
        let drawn = |a: &mut App| {
            a.files.as_mut().unwrap().hits = files::Hits {
                bar: Vec::new(),
                valid: true,
                list: Some(files::ListHit {
                    area: Rect::new(0, 0, 40, 4),
                    len: 2,
                    selected: 0,
                    offset: 0,
                    boxed: false,
                }),
                side: None,
            };
        };
        let now = std::time::Instant::now();
        let sel = |a: &App| a.files.as_ref().unwrap().selected;
        drawn(&mut a);
        // Never: other buttons, release, drag, moves, modifier keys.
        for kind in [
            MouseEventKind::Down(MouseButton::Middle),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Drag(MouseButton::Left),
            MouseEventKind::Moved,
            MouseEventKind::ScrollLeft,
        ] {
            assert_eq!(a.on_mouse(ev(kind, KeyModifiers::NONE), now), Flow::Idle);
        }
        for m in [
            KeyModifiers::SHIFT,
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
        ] {
            let kind = MouseEventKind::Down(MouseButton::Left);
            assert_eq!(a.on_mouse(ev(kind, m), now), Flow::Idle);
        }
        assert_eq!(sel(&a), 0);
        // A click selects; the next one waits for a new frame.
        assert_eq!(a.on_mouse(click, now), Flow::Redraw);
        assert_eq!(sel(&a), 1);
        assert!(!a.files.as_ref().unwrap().hits.valid);
        // A key that changed something: clicks wait for the frame too.
        drawn(&mut a);
        a.on_key(key(KeyCode::Char('k')));
        assert_eq!(a.on_mouse(click, now), Flow::Idle);
        assert_eq!(sel(&a), 0);
        // Help: a click closes it (and selects nothing). A dialog: a click
        // beside its close key does nothing. Mouse off: nothing.
        drawn(&mut a);
        a.help = true;
        assert_eq!(a.on_mouse(click, now), Flow::Redraw);
        assert!(!a.help);
        drawn(&mut a);
        a.dialog = Some(Dialog::Notice {
            title: "x".to_owned(),
            lines: vec![],
        });
        a.clicks.valid = true;
        assert_eq!(a.on_mouse(click, now), Flow::Idle);
        assert!(a.dialog.is_some());
        a.dialog = None;
        a.mouse = false;
        assert_eq!(a.on_mouse(click, now), Flow::Idle);
        let right = ev(MouseEventKind::Down(MouseButton::Right), KeyModifiers::NONE);
        drawn(&mut a);
        assert_eq!(
            a.on_mouse(right, now),
            Flow::Idle,
            "no menu with the mouse off"
        );
        assert!(a.files.as_ref().unwrap().menu.is_none());
        a.mouse = true;
        assert_eq!(sel(&a), 0);
        // The terminal reports the mouse in Files and Storage, each change
        // once.
        a.mouse = true;
        assert_eq!(
            (a.take_mouse_change(), a.take_mouse_change()),
            (Some(true), None)
        );
        a.on_key(key(KeyCode::Tab));
        assert_eq!(a.screen, Screen::Storage);
        assert_eq!(a.take_mouse_change(), None, "still on in Storage");
        a.on_key(key(KeyCode::Tab));
        assert_eq!(a.take_mouse_change(), None);
        // Mouse off from the Settings screen: saved, then sent once.
        let file = t.path("home/.config/cakefs/config");
        a.config_file = Some(file.clone());
        let log = crate::core::log::Log::open(&t.path("state/log"), false);
        a.change_setting(Setting::Mouse(false), log);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mouse = off\n");
        assert_eq!((a.mouse, a.take_mouse_change()), (false, Some(false)));
        a.on_key(key(KeyCode::Tab));
        a.on_key(key(KeyCode::Tab));
        assert_eq!(a.take_mouse_change(), None, "off stays off in both views");
    }

    #[test]
    fn settings_screen_saves_a_step_and_uses_it_at_once() {
        let t = crate::testdir::TestDir::new();
        t.write("home/Data/.hidden", b"x");
        t.write("home/Data/shown", b"x");
        let file = t.path("home/.config/cakefs/config");
        let old = "# mine\npin = /x\nterminal = /Opt/T\n";
        t.write("home/.config/cakefs/config", old.as_bytes());
        let (config, _) = crate::core::config::load_from(&file);
        let log = |dry| crate::core::log::Log::open(&t.path("state/log"), dry);
        let mut a = App::with_disks(Options::default());
        a.configure(&config, None);
        a.config_file = Some(file.clone());
        a.show_files(Some(t.path("home/Data")));
        let shown = |a: &App| a.files.as_ref().unwrap().view.len();
        assert_eq!(shown(&a), 1);
        // `,` opens it; the terminal row only explains.
        assert_eq!(a.on_key(key(KeyCode::Char(','))), Flow::Redraw);
        let v = a.files.as_ref().unwrap().settings.as_ref().unwrap();
        assert_eq!(v.terminal.0, "/Opt/T");
        // The terminal row (before the opener, problems and keys rows): a
        // field with the program of the config file; Esc leaves it unsaved.
        a.on_key(key(KeyCode::Char('G')));
        for _ in 0..3 {
            a.on_key(key(KeyCode::Char('k')));
        }
        a.on_key(key(KeyCode::Enter));
        let field = |a: &App| {
            let s = a.files.as_ref().unwrap().settings.as_ref().unwrap();
            s.field.as_ref().map(|f| f.text.clone())
        };
        assert_eq!(field(&a).as_deref(), Some("/Opt/T"));
        // Typing: no key of the map is translated (q is a letter here).
        a.on_key(key(KeyCode::Char('q')));
        assert_eq!(field(&a).as_deref(), Some("/Opt/Tq"));
        a.on_key(key(KeyCode::Esc));
        assert_eq!(field(&a), None);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), old);
        // Hidden row, Enter: the step goes to the app (tests never let the
        // app open the real action log, so the screen is asked directly).
        a.on_key(key(KeyCode::Char('g')));
        a.on_key(key(KeyCode::Char('j')));
        a.on_key(key(KeyCode::Char('j')));
        a.on_key(key(KeyCode::Char('j')));
        a.on_key(key(KeyCode::Char('j')));
        let f = a.files.as_mut().unwrap();
        assert_eq!(
            f.key(key(KeyCode::Enter)),
            files::Flow::Setting(Setting::Hidden(true))
        );
        assert_eq!(
            f.key(key(KeyCode::Left)),
            files::Flow::Setting(Setting::Hidden(false))
        );
        // No action log: a notice, nothing changes.
        a.change_setting(Setting::Hidden(true), Err(std::io::Error::other("no log")));
        assert!(
            notice_text(&a).contains("action log"),
            "{}",
            notice_text(&a)
        );
        assert_eq!(
            (std::fs::read_to_string(&file).unwrap().as_str(), shown(&a)),
            (old, 1)
        );
        a.dialog = None;
        // Dry run: used now, not saved.
        a.change_setting(Setting::Hidden(true), log(true));
        assert!(
            message(&a).starts_with("DRY-RUN: not saved"),
            "{}",
            message(&a)
        );
        assert_eq!(
            (std::fs::read_to_string(&file).unwrap().as_str(), shown(&a)),
            (old, 2)
        );
        // Saved: one line added, the rest kept; the screen shows it.
        a.change_setting(Setting::Hidden(false), log(false));
        a.change_setting(
            Setting::Sort(crate::storage::browser::SortKey::Date),
            log(false),
        );
        assert_eq!(message(&a), "Saved: sort = date");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("{old}hidden = no\nsort = date\n")
        );
        assert_eq!(shown(&a), 1);
        let v = a.files.as_ref().unwrap().settings.as_ref().unwrap();
        assert_eq!(
            (v.values.hidden, v.values.sort),
            (Some(false), SortKey::Date)
        );
        assert_eq!(a.sort, SortKey::Date);
        // `,` again leaves; the folder is shown.
        a.on_key(key(KeyCode::Char(',')));
        assert!(!a.files.as_ref().unwrap().in_view());
        // A refusal (the config file is a link) is shown, nothing changes.
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(t.path("home/Data/shown"), &file).unwrap();
        a.change_setting(Setting::Hidden(true), log(false));
        assert!(notice_text(&a).contains("is a link"));
        assert_eq!(
            (shown(&a), std::fs::read(t.path("home/Data/shown")).unwrap()),
            (1, b"x".to_vec())
        );
    }

    #[test]
    fn t_asks_with_the_full_program_path_and_dry_run_starts_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let t = crate::testdir::TestDir::new();
        t.write("work/sub/x", b"");
        t.write("bin/My-Term", b"#!/bin/sh\ntouch \"$HOME_OUT\"\n");
        let term = t.path("bin/My-Term");
        std::fs::set_permissions(&term, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut a = App::with_disks(Options::default());
        a.terminal = Some(term.to_str().unwrap().to_owned());
        a.show_files(Some(t.path("work")));
        // The selected folder; the question shows the full path.
        a.on_key(key(KeyCode::Char('t')));
        let Some(Dialog::Terminal {
            dir,
            program,
            shown,
        }) = &a.dialog
        else {
            panic!("expected the question");
        };
        assert_eq!(
            (dir, program, shown),
            (&t.path("work/sub"), &term, &t.path("work"))
        );
        assert_eq!(
            a.on_key(key(KeyCode::Char('x'))),
            Flow::Idle,
            "other keys wait"
        );
        a.on_key(key(KeyCode::Esc));
        assert!(a.dialog.is_none());
        assert_eq!(message(&a), "Cancelled: nothing was started.");
        // y in dry-run: logged, not started.
        a.on_key(key(KeyCode::Char('t')));
        let Some(Dialog::Terminal {
            dir,
            program,
            shown,
        }) = a.dialog.take()
        else {
            panic!("expected the question");
        };
        let log = crate::core::log::Log::open(&t.path("state/log"), true);
        a.start_terminal(&dir, &program, &shown, log);
        let want = format!(
            "DRY-RUN: would start {} in {}",
            term.display(),
            dir.display()
        );
        assert_eq!(message(&a), want);
        let log = std::fs::read_to_string(t.path("state/log")).unwrap();
        assert!(log.contains("DRY-RUN TERMINAL OK"), "{log}");
        // A program from the folder shown is never started.
        t.write("work/run-me", b"#!/bin/sh\n");
        std::fs::set_permissions(
            t.path("work/run-me"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        a.terminal = Some(t.path("work/run-me").to_str().unwrap().to_owned());
        a.on_key(key(KeyCode::Char('t')));
        let Some(Dialog::Notice { lines, .. }) = &a.dialog else {
            panic!("expected the refusal");
        };
        assert!(lines[0].contains("never run"), "{lines:?}");
    }

    #[test]
    fn c_in_the_trash_removes_info_files_without_an_item() {
        use crate::core::trash::Trash;
        let t = crate::testdir::TestDir::new();
        t.write("data/Trash/files/item.txt", b"item");
        t.write("data/Trash/info/item.txt.trashinfo", b"[Trash Info]\n");
        t.write("data/Trash/info/gone.txt.trashinfo", b"[Trash Info]\n");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(t.path("data/Trash/info/gone.txt.trashinfo"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(t.path("data")));
        trash_view(&mut a, &t);
        let stray = t.path("data/Trash/info/gone.txt.trashinfo");
        assert_eq!(
            a.files.as_ref().unwrap().trash.as_ref().unwrap().strays,
            std::slice::from_ref(&stray)
        );
        a.on_key(key(KeyCode::Char('C')));
        let Some(Dialog::Strays(paths)) = a.dialog.take() else {
            panic!("expected the question");
        };
        assert_eq!(paths, std::slice::from_ref(&stray));
        let trash = Trash::new(t.path("data"));
        let log = crate::core::log::Log::open(&t.path("state/log"), true);
        a.drop_strays(Some(&trash), &paths, log);
        assert_eq!(message(&a), "DRY-RUN: logged, no info file was removed.");
        assert!(stray.exists());
        let log = crate::core::log::Log::open(&t.path("state/log"), false);
        a.drop_strays(Some(&trash), &paths, log);
        assert_eq!(message(&a), "Removed 1 info file.");
        assert!(!stray.exists() && t.path("data/Trash/info/item.txt.trashinfo").exists());
        assert!(
            a.files
                .as_ref()
                .unwrap()
                .trash
                .as_ref()
                .unwrap()
                .strays
                .is_empty()
        );
        a.on_key(key(KeyCode::Char('C')));
        assert!(a.dialog.is_none());
        assert_eq!(message(&a), "No info files without an item.");
    }

    #[test]
    fn i_shows_properties_and_s_measures_only_folders() {
        let t = crate::testdir::TestDir::new();
        t.write("work/sub/a.txt", b"abc");
        t.write("work/z.txt", b"12345");
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(t.path("work")));
        // The selected folder: nothing measured until S.
        a.on_key(key(KeyCode::Char('I')));
        let Some(Dialog::Props(p)) = &a.dialog else {
            panic!("expected the properties");
        };
        assert_eq!(
            (p.name.as_str(), p.kind, p.measure.is_none()),
            ("sub", "Folder", true)
        );
        assert_eq!(
            a.on_key(key(KeyCode::Char('x'))),
            Flow::Idle,
            "other keys wait"
        );
        a.on_key(key(KeyCode::Char('S')));
        let start = std::time::Instant::now();
        while matches!(&a.dialog, Some(Dialog::Props(p)) if p.measuring()) {
            assert!(start.elapsed().as_secs() < 10);
            a.tick();
        }
        let Some(Dialog::Props(p)) = &a.dialog else {
            panic!("the dialog stays open");
        };
        assert_eq!(p.measure.as_ref().unwrap().result, Some(Ok((3, 1))));
        a.on_key(key(KeyCode::Esc));
        assert!(a.dialog.is_none());
        // A file: its size, no S.
        a.files.as_mut().unwrap().key(key(KeyCode::Char('j')));
        a.on_key(key(KeyCode::Char('I')));
        let Some(Dialog::Props(p)) = &mut a.dialog else {
            panic!("expected the properties");
        };
        assert_eq!((p.kind, p.size), ("File", 5));
        p.start_measure();
        assert!(p.measure.is_none());
    }

    #[test]
    fn h_and_t_switch_between_the_views() {
        let t = crate::testdir::TestDir::new();
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(t.path("")));
        a.on_key(key(KeyCode::Char('H')));
        let f = a.files.as_ref().unwrap();
        // Tests never read the real list: an empty one, nothing loading.
        assert!(
            f.recents
                .as_ref()
                .is_some_and(|v| v.rows.is_empty() && !v.loading())
        );
        a.on_key(key(KeyCode::Char('T')));
        let f = a.files.as_ref().unwrap();
        assert!(f.trash.is_some() && f.recents.is_none());
        a.on_key(key(KeyCode::Char('H')));
        let f = a.files.as_ref().unwrap();
        assert!(f.trash.is_none() && f.recents.is_some());
        a.on_key(key(KeyCode::Char('H')));
        assert!(a.files.as_ref().unwrap().recents.is_none());
    }

    #[test]
    fn trash_view_restores_asks_on_taken_places_and_refuses_what_changed() {
        use crate::core::trash::Trash;
        let t = crate::testdir::TestDir::new();
        let p = |r: &str| t.path(r);
        for (n, data) in [
            ("a.txt", "old a"),
            ("b.txt", "b"),
            ("gone/c.txt", "c"),
            ("d.txt", "d"),
        ] {
            t.write(&format!("home/work/{n}"), data.as_bytes());
        }
        t.write("home/work/e.txt", b"e");
        let trash = Trash::new(p("data"));
        for n in ["a.txt", "b.txt", "gone/c.txt", "d.txt", "e.txt"] {
            trash.put(&p(&format!("home/work/{n}"))).unwrap();
        }
        std::fs::remove_dir(p("home/work/gone")).unwrap();
        t.write("home/work/a.txt", b"new a");
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(p("home/work")));
        assert_eq!(
            a.files.as_mut().unwrap().key(key(KeyCode::Char('T'))),
            files::Flow::OpenTrash
        );
        trash_view(&mut a, &t);
        assert_eq!(
            trash_names(&a),
            ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]
        );
        a.on_key(key(KeyCode::Char('d')));
        assert!(
            message(&a).starts_with("Already in the trash"),
            "{}",
            message(&a)
        );
        // The old place is taken: ask. Esc does nothing; k keeps both.
        trash_key(&mut a, &t, 'R');
        assert!(matches!(a.dialog, Some(Dialog::Conflict(_))));
        a.on_key(key(KeyCode::Esc));
        assert!(a.dialog.is_none() && p("data/Trash/files/a.txt").exists());
        trash_key(&mut a, &t, 'R');
        a.on_key(key(KeyCode::Char('k')));
        run_open_dialog(&mut a, &t, false);
        assert_eq!(std::fs::read(p("home/work/a.txt")).unwrap(), b"new a");
        assert_eq!(std::fs::read(p("home/work/a (2).txt")).unwrap(), b"old a");
        assert!(
            message(&a).contains("restored from the trash"),
            "{}",
            message(&a)
        );
        assert_eq!(trash_names(&a), ["b.txt", "c.txt", "d.txt", "e.txt"]);
        // A free place: back, out of the trash (item and info).
        trash_key(&mut a, &t, 'R');
        run_open_dialog(&mut a, &t, false);
        assert_eq!(std::fs::read(p("home/work/b.txt")).unwrap(), b"b");
        assert!(!p("data/Trash/files/b.txt").exists());
        assert!(!p("data/Trash/info/b.txt.trashinfo").exists());
        // The old folder is gone: refused, never made again.
        assert_eq!(trash_names(&a), ["c.txt", "d.txt", "e.txt"]);
        trash_key(&mut a, &t, 'R');
        run_open_dialog(&mut a, &t, false);
        assert!(
            notice_text(&a).contains("destination"),
            "{}",
            notice_text(&a)
        );
        assert!(!p("home/work/gone").exists() && p("data/Trash/files/c.txt").exists());
        a.dialog = None;
        // Swapped after it was shown: refused, the new one stays.
        a.files.as_mut().unwrap().key(key(KeyCode::Char('j')));
        trash_key(&mut a, &t, 'R');
        std::fs::remove_file(p("data/Trash/files/d.txt")).unwrap();
        std::fs::write(p("data/Trash/files/d.txt"), b"swapped").unwrap();
        run_open_dialog(&mut a, &t, false);
        assert!(
            notice_text(&a).contains("changed or is gone"),
            "{}",
            notice_text(&a)
        );
        assert!(!p("home/work/d.txt").exists());
        a.dialog = None;
        // The info changed after it was shown: restore() refuses.
        a.files.as_mut().unwrap().key(key(KeyCode::Char('j')));
        trash_key(&mut a, &t, 'R');
        let other = format!(
            "[Trash Info]\nPath={}\n",
            p("home/elsewhere/e.txt").display()
        );
        std::fs::write(p("data/Trash/info/e.txt.trashinfo"), other).unwrap();
        run_open_dialog(&mut a, &t, false);
        assert!(
            notice_text(&a).contains("trash info says"),
            "{}",
            notice_text(&a)
        );
        assert!(!p("home/work/e.txt").exists() && p("data/Trash/files/e.txt").exists());
        let log = std::fs::read_to_string(p("state/log")).unwrap();
        assert_eq!(log.matches("RESTORE OK").count(), 2, "{log}");
        assert_eq!(log.matches("RESTORE FAIL").count(), 1, "{log}");
        assert!(!log.contains("c.txt"), "refused before the log: {log}");
    }

    #[test]
    fn trash_view_deletes_for_good_after_the_word_and_never_follows_links() {
        use crate::core::trash::Trash;
        let t = crate::testdir::TestDir::new();
        let p = |r: &str| t.path(r);
        t.write("outside/keep.txt", b"keep");
        t.write("home/work/dir/in.txt", b"in");
        std::os::unix::fs::symlink(p("outside"), p("home/work/dir/link")).unwrap();
        t.write("home/work/x.txt", b"x");
        let trash = Trash::new(p("data"));
        trash.put(&p("home/work/dir")).unwrap();
        trash.put(&p("home/work/x.txt")).unwrap();
        t.write("data/Trash/files/orphan", b"o");
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(p("home/work")));
        trash_view(&mut a, &t);
        assert_eq!(trash_names(&a), ["dir", "orphan", "x.txt"]);
        // D: y, then the wrong word cancels.
        trash_key(&mut a, &t, 'D');
        a.on_key(key(KeyCode::Char('y')));
        assert!(matches!(&a.dialog, Some(Dialog::Confirm(c)) if c.step == 2));
        for ch in "delete".chars() {
            a.on_key(key(KeyCode::Char(ch)));
        }
        a.on_key(key(KeyCode::Enter));
        assert!(a.dialog.is_none() && p("data/Trash/files/dir").exists());
        // E: every row; the word is "empty". Dry run first.
        trash_key(&mut a, &t, 'E');
        a.on_key(key(KeyCode::Char('y')));
        for ch in "empty".chars() {
            a.on_key(key(KeyCode::Char(ch)));
        }
        let Some(Dialog::Confirm(c)) = &a.dialog else {
            panic!("expected the question");
        };
        assert_eq!((c.targets.len(), c.typed.as_str()), (3, "empty"));
        assert_eq!(actions::confirm_word(c.action), Some("empty"));
        run_open_dialog(&mut a, &t, true);
        assert!(message(&a).starts_with("DRY-RUN"), "{}", message(&a));
        assert_eq!(std::fs::read_dir(p("data/Trash/files")).unwrap().count(), 3);
        assert_eq!(trash_names(&a).len(), 3);
        trash_key(&mut a, &t, 'E');
        run_open_dialog(&mut a, &t, false);
        assert_eq!(std::fs::read_dir(p("data/Trash/files")).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(p("data/Trash/info")).unwrap().count(), 0);
        assert_eq!(std::fs::read(p("outside/keep.txt")).unwrap(), b"keep");
        assert!(trash_names(&a).is_empty());
        let log = std::fs::read_to_string(p("state/log")).unwrap();
        assert_eq!(log.matches("DRY-RUN EMPTY PLAN").count(), 3, "{log}");
        let real = log.lines().filter(|l| !l.contains("DRY-RUN"));
        assert_eq!(real.filter(|l| l.contains("EMPTY OK")).count(), 3, "{log}");
        // T closes the view again.
        a.on_key(key(KeyCode::Char('T')));
        assert!(a.files.as_ref().unwrap().trash.is_none());
    }

    #[test]
    fn files_undo_in_a_dry_run_changes_nothing() {
        let t = crate::testdir::TestDir::new();
        t.write("home/work/a.txt", b"a");
        std::fs::create_dir_all(t.path("home/work/to")).unwrap();
        let mut a = App::with_disks(Options::default());
        a.dry_run = true;
        a.show_files(Some(t.path("home/work")));
        // A dry-run trash has no place in the trash: nothing to undo.
        select(&mut a, &t.path("home/work/a.txt"));
        files_action(&mut a, &t, Action::Trash, true);
        a.on_key(key(KeyCode::Char('u')));
        assert_eq!(message(&a), "Nothing to undo.");
        // A dry-run move: its undo is a dry run too.
        let items = a.files.as_mut().unwrap().action_items();
        let guard = Ok(Guard::new(&t.path("home"), vec![]));
        let Some(Dialog::Picker(pk)) = actions::confirm_for(items, Action::Move, guard, false)
        else {
            panic!("expected the picker");
        };
        a.dialog = Some(actions::confirm_destination(*pk, t.path("home/work/to")));
        run_open_dialog(&mut a, &t, true);
        a.on_key(key(KeyCode::Char('u')));
        // No conflict question (a.txt is still there: nothing moved).
        run_open_dialog(&mut a, &t, true);
        assert!(t.path("home/work/a.txt").exists() && !t.path("home/work/to/a.txt").exists());
        assert!(message(&a).starts_with("DRY-RUN"), "{}", message(&a));
        let log = std::fs::read_to_string(t.path("state/log")).unwrap();
        let to = format!("to=\"{}\"", t.path("home/work/a.txt").display());
        assert!(log.lines().last().unwrap().contains(&to), "{log}");
        assert!(log.lines().all(|l| l.contains("DRY-RUN")), "{log}");
    }

    #[test]
    fn files_trash_and_delete_use_the_engine_and_update_the_list() {
        let t = crate::testdir::TestDir::new();
        t.write("home/work/a.txt", b"aaa");
        t.write("home/work/keep", b"");
        t.write("home/work/sub/x", b"x");
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(t.path("home/work")));
        let names = |a: &App| -> Vec<String> {
            let f = a.files.as_ref().unwrap();
            let l = f.listing.as_ref().unwrap();
            f.view
                .iter()
                .map(|&i| String::from_utf8_lossy(&l.rows[i as usize].entry.name).into_owned())
                .collect()
        };
        assert_eq!(names(&a), ["a.txt", "keep", "sub"]);
        // `d` asks through the Files view.
        a.on_key(key(KeyCode::Char('d')));
        assert!(matches!(&a.dialog, Some(Dialog::Confirm(c)) if c.action == Action::Trash));
        a.on_key(key(KeyCode::Esc));
        assert!(t.path("home/work/a.txt").exists(), "cancelled");
        assert_eq!(
            a.files.as_ref().unwrap().message.as_deref(),
            Some("Cancelled: nothing was done.")
        );
        // Trash the selected file.
        files_action(&mut a, &t, Action::Trash, false);
        assert!(!t.path("home/work/a.txt").exists());
        assert!(t.path("data/Trash/files/a.txt").exists());
        assert_eq!(names(&a), ["keep", "sub"]);
        let msg = a.files.as_ref().unwrap().message.clone().unwrap();
        assert_eq!(
            msg, "1 item moved to the trash",
            "no size: folders unmeasured"
        );
        // Dry run of a permanent delete of the marked folder: nothing changes.
        a.on_key(key(KeyCode::Char('j')));
        a.on_key(key(KeyCode::Char(' ')));
        files_action(&mut a, &t, Action::Delete, true);
        assert!(t.path("home/work/sub/x").exists());
        assert_eq!(names(&a), ["keep", "sub"]);
        let msg = a.files.as_ref().unwrap().message.clone().unwrap();
        assert!(msg.starts_with("DRY-RUN"), "{msg}");
        // The real delete.
        files_action(&mut a, &t, Action::Delete, false);
        assert!(!t.path("home/work/sub").exists());
        assert_eq!(names(&a), ["keep"]);
        assert_eq!(a.files.as_ref().unwrap().marked(), 0);
    }

    #[test]
    fn files_rename_and_create_go_through_guard_and_log() {
        use crate::core::log::Log;
        let t = crate::testdir::TestDir::new();
        t.write("home/work/a.txt", b"a");
        t.write("home/work/b.txt", b"b");
        let mut a = App::with_disks(Options::default());
        a.show_files(Some(t.path("home/work")));
        let sandbox = |dry| {
            (
                Log::open(&t.path("state/log"), dry),
                Ok(Guard::new(&t.path("home"), vec![])),
            )
        };
        let ask = |a: &mut App, keys: &str| {
            for c in keys.chars() {
                a.on_key(key(KeyCode::Char(c)));
            }
            let f = a.files.as_mut().unwrap();
            match f.key(key(KeyCode::Enter)) {
                files::Flow::Edit(req) => req,
                other => panic!("expected an edit, got {other:?}"),
            }
        };
        // Rename a.txt onto b.txt: refused, both stay, prompt open again.
        a.on_key(key(KeyCode::Char('r')));
        a.files
            .as_mut()
            .unwrap()
            .prompt
            .as_mut()
            .unwrap()
            .text
            .clear();
        let req = ask(&mut a, "b.txt");
        let (log, guard) = sandbox(false);
        a.edit_files(req, log, guard);
        let f = a.files.as_ref().unwrap();
        assert!(
            f.prompt
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("already exists")
        );
        assert_eq!(std::fs::read(t.path("home/work/b.txt")).unwrap(), b"b");
        a.files.as_mut().unwrap().prompt = None;
        // A new folder, then the dry run of a new file.
        a.on_key(key(KeyCode::Char('n')));
        let req = ask(&mut a, "New");
        let (log, guard) = sandbox(false);
        a.edit_files(req, log, guard);
        assert!(t.path("home/work/New").is_dir());
        let f = a.files.as_ref().unwrap();
        assert_eq!(f.selected_path(), Some(t.path("home/work/New")));
        a.on_key(key(KeyCode::Char('N')));
        let req = ask(&mut a, "x.txt");
        let (log, guard) = sandbox(true);
        a.edit_files(req, log, guard);
        assert!(!t.path("home/work/x.txt").exists());
        assert!(
            a.files
                .as_ref()
                .unwrap()
                .message
                .as_deref()
                .unwrap()
                .starts_with("DRY-RUN")
        );
        let text = std::fs::read_to_string(t.path("state/log")).unwrap();
        assert!(
            text.contains("MKDIR OK") && text.contains("DRY-RUN MKFILE"),
            "{text}"
        );
        // No log: nothing happens.
        a.on_key(key(KeyCode::Char('n')));
        let req = ask(&mut a, "Other");
        a.edit_files(
            req,
            Err(std::io::Error::other("broken")),
            Ok(Guard::new(&t.path("home"), vec![])),
        );
        assert!(!t.path("home/work/Other").exists());
    }

    #[test]
    fn hidden_setting_applies_to_both_views() {
        let mut a = app(false);
        a.configure(&Config::default(), None);
        assert!(
            a.show_hidden && !a.files_hidden,
            "defaults: Files off, Storage on"
        );
        let set = |v| Config {
            show_hidden: Some(v),
            dirs_first: true,
            ..Config::default()
        };
        a.configure(&set(true), None);
        assert!(a.show_hidden && a.files_hidden);
        a.configure(&set(false), None);
        assert!(!a.show_hidden && !a.files_hidden && a.dirs_first);
        assert!(!a.browser.as_ref().unwrap().show_hidden);
        a.show_files(None);
        let f = a.files.as_ref().unwrap();
        assert!(!f.show_hidden && f.sorting.dirs_first);
    }

    #[test]
    fn files_view_quits_with_q_and_ctrl_c_but_never_with_esc() {
        for k in [
            key(KeyCode::Char('q')),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            let mut a = app(true);
            a.on_key(key(KeyCode::Tab));
            assert_eq!(a.on_key(k), Flow::Quit);
        }
        let mut a = app(true);
        a.on_key(key(KeyCode::Tab));
        for _ in 0..3 {
            assert_ne!(a.on_key(key(KeyCode::Esc)), Flow::Quit);
        }
    }

    #[test]
    fn search_mode_takes_letters() {
        let mut a = app(false);
        a.on_key(key(KeyCode::Char('/')));
        a.on_key(key(KeyCode::Char('q')));
        let b = a.browser.as_ref().unwrap();
        assert_eq!(b.filter, "q", "q is typed, not quit");
        assert!(b.view.is_empty());
        a.on_key(key(KeyCode::Esc));
        let b = a.browser.as_ref().unwrap();
        assert!(b.filter.is_empty() && !b.searching);
        assert_eq!(b.view.len(), 2);
    }

    #[test]
    fn help_closes_on_any_key() {
        let mut a = app(false);
        a.on_key(key(KeyCode::Char('?')));
        assert!(a.help);
        assert_eq!(a.on_key(key(KeyCode::Char('q'))), Flow::Redraw);
        assert!(!a.help);
    }

    #[test]
    fn confirm_dialog_keys() {
        use crate::core::delete::Target;
        let mut a = app(false);
        let confirm = |action| {
            Dialog::Confirm(Confirm {
                action,
                nodes: vec![1],
                targets: vec![Target {
                    path: "/nonexistent/x".into(),
                    size: 1,
                    entries: 1,
                    name: None,
                    to_dir: None,
                    ident: None,
                    stamp: None,
                    keep: Vec::new(),
                }],
                refused: vec![],
                total: 1,
                step: 1,
                typed: String::new(),
                dest: None,
                other_disk: false,
                size_known: true,
                stays: Vec::new(),
            })
        };
        // Trash: anything but y cancels (Enter too).
        for k in [
            KeyCode::Enter,
            KeyCode::Char('n'),
            KeyCode::Char('Y'),
            KeyCode::Esc,
        ] {
            a.dialog = Some(confirm(Action::Trash));
            assert_eq!(a.on_key(key(k)), Flow::Redraw);
            assert!(a.dialog.is_none() && a.running.is_none(), "{k:?}");
        }
        // Permanent: y goes to step 2; a wrong word cancels.
        a.dialog = Some(confirm(Action::Delete));
        a.on_key(key(KeyCode::Char('y')));
        assert!(matches!(&a.dialog, Some(Dialog::Confirm(c)) if c.step == 2));
        for ch in "delet".chars() {
            a.on_key(key(KeyCode::Char(ch)));
        }
        a.on_key(key(KeyCode::Enter));
        assert!(a.dialog.is_none() && a.running.is_none());
        // Esc in step 2 cancels as well.
        a.dialog = Some(confirm(Action::Delete));
        a.on_key(key(KeyCode::Char('y')));
        a.on_key(key(KeyCode::Char('v')));
        a.on_key(key(KeyCode::Backspace));
        assert!(matches!(&a.dialog, Some(Dialog::Confirm(c)) if c.typed.is_empty()));
        a.on_key(key(KeyCode::Esc));
        assert!(a.dialog.is_none() && a.running.is_none());
        let msg = a.browser.as_ref().unwrap().message.clone().unwrap();
        assert!(msg.contains("nothing was done"));
    }

    #[test]
    fn marking_keys() {
        let mut a = app(false);
        a.on_key(key(KeyCode::Char(' ')));
        assert_eq!(a.browser.as_ref().unwrap().marks.len(), 1);
        a.on_key(key(KeyCode::Char('a')));
        assert_eq!(a.browser.as_ref().unwrap().marks.len(), 2);
        a.on_key(key(KeyCode::Char('i')));
        assert!(a.browser.as_ref().unwrap().marks.is_empty());
    }

    #[test]
    fn key_release_is_ignored() {
        let mut a = app(false);
        let release = KeyEvent {
            kind: KeyEventKind::Release,
            state: KeyEventState::NONE,
            ..key(KeyCode::Char('q'))
        };
        assert_eq!(a.on_key(release), Flow::Idle);
    }
}
