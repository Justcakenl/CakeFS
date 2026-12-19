//! Delete actions in the UI: confirmation dialogs, the background job and
//! applying its results to the tree.

use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crate::core::delete::{self, Engine, Outcome, Report, Since, Stamp, Target};
use crate::core::log::Action;
use crate::core::mounts;
use crate::core::safety::{self, Guard};
use crate::storage::browser::Browser;
use crate::ui::{display_name, format_size};

/// The word to type for a permanent delete.
pub const CONFIRM_WORD: &str = "delete";

/// The word to type before `action` starts (`None`: `y` is enough).
pub fn confirm_word(action: Action) -> Option<&'static str> {
    match action {
        Action::Delete => Some(CONFIRM_WORD),
        Action::Empty => Some("empty"),
        _ => None,
    }
}

pub enum Dialog {
    Confirm(Confirm),
    /// Choose the destination directory for a move or copy.
    Picker(Box<Picker>),
    /// Names that already exist in the chosen destination: skip, keep
    /// both or cancel. Nothing is ever overwritten.
    Conflict(Box<Conflict>),
    /// Clean-up suggestions (`x`).
    Suggest(Box<crate::storage::suggest::Suggest>),
    /// Duplicate files below the folder shown (`F`).
    Dupes(Box<crate::storage::dupes::Dupes>),
    /// The largest files of the scan (`L`).
    Largest(Box<crate::storage::largest::Largest>),
    /// Where the scan grew since an earlier scan (`n`).
    Growth(Box<crate::storage::history::Growth>),
    /// Rename many items (`r` with marks in Files): old -> new, then `y`.
    Renames(Box<crate::files::rename_many::Preview>),
    /// Pin (`on`) or unpin folder `dir` in the config file `file`?
    /// `y` does it, `Esc` cancels.
    Pin {
        dir: PathBuf,
        on: bool,
        file: PathBuf,
    },
    /// Start `program` in `dir` (`t`)? `y` does it, `Esc` cancels.
    /// `shown`: the folder in the list (its programs are never run).
    Terminal {
        dir: PathBuf,
        program: PathBuf,
        shown: PathBuf,
    },
    /// Remove these `.trashinfo` files that have no item? `y` does it.
    Strays(Vec<PathBuf>),
    /// Properties of one entry (`I`); `S` measures a folder.
    Props(Box<crate::files::props::Props>),
    /// Information only; any key closes it.
    Notice {
        title: String,
        lines: Vec<String>,
    },
}

pub struct Confirm {
    pub action: Action,
    /// Tree nodes of `targets` (same order).
    pub nodes: Vec<u32>,
    pub targets: Vec<Target>,
    /// Entries the guard refused, with the reason (shown, not acted on).
    pub refused: Vec<String>,
    pub total: u64,
    /// 1 = first question; 2 = type the word (permanent delete only).
    pub step: u8,
    pub typed: String,
    /// Destination directory for a move or copy.
    pub dest: Option<PathBuf>,
    /// The destination is on another file system: copy + compare (+ delete).
    pub other_disk: bool,
    /// `total` covers everything (Storage scanned it); `false` in Files,
    /// where folder sizes are not measured.
    pub size_known: bool,
    /// Duplicate files: the copies that stay (shown, never acted on).
    pub stays: Vec<PathBuf>,
}

/// A delete job running in the background.
pub struct Running {
    pub action: Action,
    pub progress: Arc<delete::Progress>,
    pub total: usize,
    pub started: Instant,
    nodes: Vec<u32>,
    /// Size of each target (same order), for the summary.
    sizes: Vec<u64>,
    /// The sizes cover everything (see [`Confirm::size_known`]).
    size_known: bool,
    dest: Option<PathBuf>,
    /// Undo: every item goes back to its own folder.
    back: bool,
    cancel: Arc<AtomicBool>,
    handle: JoinHandle<Vec<Report>>,
    dry_run: bool,
}

impl Running {
    pub fn finished(&self) -> bool {
        self.handle.is_finished()
    }

    /// Ask the job to stop after the current entry.
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }

    pub fn cancelling(&self) -> bool {
        self.cancel.load(Relaxed)
    }

    /// Wait for the job; returns nodes, sizes and reports in target order.
    fn wait(self) -> (Vec<u32>, Vec<u64>, Vec<Report>) {
        // panic=abort: a panicking job ends the process, join cannot fail.
        let reports = self.handle.join().unwrap_or_default();
        (self.nodes, self.sizes, reports)
    }
}

/// Build the confirmation for `action` on the marked (or selected) entries.
/// Every path is checked by `guard` here already, so refusals are visible
/// before anything is confirmed; the engine checks again right before acting.
pub fn prepare(b: &Browser, action: Action, guard: io::Result<Guard>) -> Option<Dialog> {
    let nodes = b.action_nodes();
    if nodes.is_empty() {
        return None;
    }
    let items: Vec<Item> = {
        let tree = b.job.lock();
        nodes
            .into_iter()
            .map(|n| Item {
                id: n,
                path: PathBuf::from(OsStr::from_bytes(&tree.path(n))),
                size: tree.node(n).size,
                entries: u64::from(tree.node(n).items) + 1,
            })
            .collect()
    };
    confirm_for(items, action, guard, true)
}

/// One entry to act on: `id` is how the caller finds it again (a tree node
/// in Storage, a row in Files), `entries` 0 when unknown.
pub struct Item {
    pub id: u32,
    pub path: PathBuf,
    pub size: u64,
    pub entries: u64,
}

/// The confirmation (or picker, or refusal notice) for `items`.
pub fn confirm_for(
    items: Vec<Item>,
    action: Action,
    guard: io::Result<Guard>,
    size_known: bool,
) -> Option<Dialog> {
    if items.is_empty() {
        return None;
    }
    let confirm = match checked(items, action, guard, size_known, Vec::new()) {
        Ok(c) => c,
        Err(d) => return Some(*d),
    };
    if matches!(action, Action::Move | Action::Copy) {
        return Some(Dialog::Picker(Box::new(Picker::new(confirm))));
    }
    Some(Dialog::Confirm(confirm))
}

/// `v` in Files: the clipboard's items into `dest`, like `c` / `m` after
/// `dest` was picked. Each item must still be what was put on the
/// clipboard (a folder: device and inode; anything else: also size and
/// time), checked now and again by the engine right before it acts. A
/// move into the folder the item is in, and a folder into itself, are
/// refused here.
pub fn confirm_paste(
    clip: &[(PathBuf, Stamp)],
    action: Action,
    dest: PathBuf,
    guard: io::Result<Guard>,
) -> Dialog {
    let since = if action == Action::Move {
        Since::Cut
    } else {
        Since::Copied
    };
    let Ok(here) = std::fs::canonicalize(&dest) else {
        return notice(
            "Not possible",
            vec![
                format!("{} cannot be read.", dest.display()),
                "Nothing will happen.".to_owned(),
            ],
        );
    };
    let mut refused = Vec::new();
    let mut items = Vec::new();
    let now = Stamp::now_all(clip.iter().map(|(p, _)| p.as_path()));
    // The real folder of each item (resolved once per folder).
    let mut parent: Option<(&Path, Option<PathBuf>)> = None;
    for (i, ((path, stamp), now)) in clip.iter().zip(now).enumerate() {
        let (dir, name) = (path.parent(), path.file_name());
        if let Some(dir) = dir
            && parent.as_ref().is_none_or(|(d, _)| *d != dir)
        {
            parent = Some((dir, std::fs::canonicalize(dir).ok()));
        }
        let real = match (&parent, name) {
            (Some((_, Some(d))), Some(n)) => Some(d.join(n)),
            _ => None,
        };
        let why = if !now.is_some_and(|now| stamp.same_item(&now)) {
            Some(format!("changed since {}", since.word()))
        } else if action == Action::Move && real.as_deref().and_then(Path::parent) == Some(&here) {
            Some("already in this folder".to_owned())
        } else if stamp.dir && real.as_deref().is_some_and(|r| here.starts_with(r)) {
            Some("a folder cannot go into itself".to_owned())
        } else {
            None
        };
        match why {
            Some(why) => {
                let name = path.file_name().unwrap_or(path.as_os_str());
                refused.push(format!("{}: {why}", display_name(name.as_bytes())));
            }
            None => items.push(Item {
                id: i as u32,
                path: path.clone(),
                // Folders are not measured (no recursive scan in Files).
                size: if stamp.dir { 0 } else { stamp.size },
                entries: 0,
            }),
        }
    }
    let mut c = match checked(items, action, guard, false, refused) {
        Ok(c) => c,
        Err(d) => return *d,
    };
    for (&i, t) in c.nodes.iter().zip(&mut c.targets) {
        t.stamp = Some((clip[i as usize].1, since));
    }
    confirm_to(c, dest)
}

/// The confirmation for `items` (each checked by the guard, refusals
/// listed), or a notice when nothing can happen. `refused` = lines of
/// items already refused by the caller.
fn checked(
    items: Vec<Item>,
    action: Action,
    guard: io::Result<Guard>,
    size_known: bool,
    refused: Vec<String>,
) -> Result<Confirm, Box<Dialog>> {
    let guard = match guard {
        Ok(g) => g,
        Err(e) => {
            return Err(Box::new(notice(
                "Not possible",
                vec![
                    format!("Safety check not available: {e}"),
                    "Nothing will be deleted.".to_owned(),
                ],
            )));
        }
    };
    let mut confirm = Confirm {
        action,
        nodes: Vec::new(),
        targets: Vec::new(),
        refused,
        total: 0,
        step: 1,
        typed: String::new(),
        dest: None,
        other_disk: false,
        size_known,
        stays: Vec::new(),
    };
    for Item {
        id: n,
        path,
        size,
        entries,
    } in items
    {
        // A copy leaves the original in place; everything else removes it.
        let checked = match action {
            Action::Copy => safety::resolve(&path),
            _ => guard.check(&path),
        };
        match checked {
            Ok(_) => {
                confirm.nodes.push(n);
                confirm.total += size;
                confirm.targets.push(Target {
                    path,
                    size,
                    entries,
                    name: None,
                    to_dir: None,
                    ident: None,
                    stamp: None,
                    keep: Vec::new(),
                });
            }
            Err(why) => {
                let name = path.file_name().unwrap_or(path.as_os_str());
                confirm
                    .refused
                    .push(format!("{}: {why}", name.to_string_lossy()));
            }
        }
    }
    if confirm.targets.is_empty() {
        let mut lines = vec!["Nothing will happen:".to_owned()];
        lines.extend(confirm.refused);
        return Err(Box::new(notice("Refused", lines)));
    }
    Ok(confirm)
}

/// Mini file chooser: first the places (home and disks), then folders.
pub struct Picker {
    pub confirm: Confirm,
    pub places: Vec<(String, PathBuf)>,
    /// Folder being shown; `None` = the list of places.
    pub dir: Option<PathBuf>,
    /// Subfolders of `dir` (sorted).
    pub entries: Vec<String>,
    /// Row under the cursor (in folder view row 0 = "choose this folder").
    pub selected: usize,
}

pub enum Picked {
    Stay,
    Cancel,
    Chosen(PathBuf),
}

impl Picker {
    fn new(confirm: Confirm) -> Self {
        let mut places = Vec::new();
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            places.push(("Home folder".to_owned(), home));
        }
        if let Ok(m) = mounts::read_mounts() {
            for d in mounts::disks(&m) {
                places.push((format!("Disk {}", d.name), d.mount_point));
            }
        }
        Picker {
            confirm,
            places,
            dir: None,
            entries: Vec::new(),
            selected: 0,
        }
    }

    pub fn rows(&self) -> usize {
        match self.dir {
            None => self.places.len(),
            Some(_) => self.entries.len() + 1,
        }
    }

    fn open(&mut self, dir: PathBuf) {
        let mut entries: Vec<String> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            // DirEntry::file_type does not follow symlinks: real folders only.
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort_by_key(|n| n.to_lowercase());
        self.entries = entries;
        self.dir = Some(dir);
        self.selected = 0;
    }

    pub fn key(&mut self, code: crossterm::event::KeyCode) -> Picked {
        use crossterm::event::KeyCode as K;
        let last = self.rows().saturating_sub(1);
        match code {
            K::Esc | K::Char('q') => return Picked::Cancel,
            K::Up | K::Char('k') => self.selected = self.selected.saturating_sub(1),
            K::Down | K::Char('j') => self.selected = (self.selected + 1).min(last),
            K::Home | K::Char('g') => self.selected = 0,
            K::End | K::Char('G') => self.selected = last,
            K::PageUp => self.selected = self.selected.saturating_sub(10),
            K::PageDown => self.selected = (self.selected + 10).min(last),
            K::Tab => {
                self.dir = None;
                self.selected = 0;
            }
            K::Enter | K::Right | K::Char('l') => match &self.dir {
                None => {
                    if let Some((_, p)) = self.places.get(self.selected) {
                        self.open(p.clone());
                    }
                }
                Some(dir) if self.selected == 0 => return Picked::Chosen(dir.clone()),
                Some(dir) => {
                    let next = dir.join(&self.entries[self.selected - 1]);
                    self.open(next);
                }
            },
            K::Left | K::Backspace | K::Char('h') => {
                if let Some(dir) = self.dir.clone() {
                    match dir.parent() {
                        Some(up) => {
                            let from = dir.file_name().map(|n| n.to_string_lossy().into_owned());
                            self.open(up.to_path_buf());
                            if let Some(i) =
                                from.and_then(|f| self.entries.iter().position(|e| *e == f))
                            {
                                self.selected = i + 1;
                            }
                        }
                        None => {
                            self.dir = None;
                            self.selected = 0;
                        }
                    }
                }
            }
            _ => {}
        }
        Picked::Stay
    }
}

/// A move or copy whose destination already has some of the names.
pub struct Conflict {
    /// With `dest` set.
    pub confirm: Confirm,
    /// Indices in `confirm.targets` whose name is taken.
    pub clashes: Vec<usize>,
}

/// The answer to a [`Conflict`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Skip,
    KeepBoth,
}

/// Whether `name` exists in `dir`, without following a symlink: a link
/// (also a broken one) with that name counts as taken. Unknown = taken.
fn taken(dir: &Path, name: &OsStr) -> bool {
    use rustix::fs::{AtFlags, StatxFlags, statx};
    !matches!(
        statx(
            rustix::fs::CWD,
            dir.join(name),
            AtFlags::SYMLINK_NOFOLLOW,
            StatxFlags::TYPE
        ),
        Err(rustix::io::Errno::NOENT)
    )
}

/// Targets whose name is taken in `dest`, or used by an earlier target of
/// the same batch (two folders with a file of the same name).
pub(crate) fn clashes(targets: &[Target], dest: &Path) -> Vec<usize> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (i, t) in targets.iter().enumerate() {
        let (dir, name) = (target_dir(t, dest), target_name(t));
        if !seen.insert(dir.join(name)) || (taken(dir, name) && !recased(t, dir, name)) {
            out.push(i);
        }
    }
    out
}

/// `t` goes back to its own folder under a name that differs only in case,
/// and that name already is `t` itself (a folder that ignores case).
fn recased(t: &Target, dir: &Path, name: &OsStr) -> bool {
    let own = t.path.file_name().unwrap_or_default();
    t.path.parent() == Some(dir)
        && crate::core::names::only_case(own.as_bytes(), name.as_bytes())
        && delete::identity(&t.path).is_some_and(|i| delete::identity(&dir.join(name)) == Some(i))
}

/// Where `t` goes: its own folder (undo) or the job's destination.
fn target_dir<'a>(t: &'a Target, dest: &'a Path) -> &'a Path {
    t.to_dir.as_deref().unwrap_or(dest)
}

/// The name `t` gets there: its new name (undo, keep both) or its own.
fn target_name(t: &Target) -> &OsStr {
    t.name
        .as_deref()
        .unwrap_or_else(|| t.path.file_name().unwrap_or_default())
}

/// Apply the answer: drop the clashing items, or give each a free
/// `name (2).ext` (checked; items without a free name are refused).
pub fn resolve_conflict(c: Conflict, choice: Choice) -> Dialog {
    let Conflict {
        mut confirm,
        clashes,
    } = c;
    let dest = confirm.dest.clone().unwrap_or_default();
    let mut drop = vec![false; confirm.targets.len()];
    match choice {
        Choice::Skip => clashes.iter().for_each(|&i| drop[i] = true),
        Choice::KeepBoth => {
            // Names of the items that keep theirs are taken too.
            let mut used: std::collections::HashSet<PathBuf> = confirm
                .targets
                .iter()
                .enumerate()
                .filter(|(i, _)| !clashes.contains(i))
                .map(|(_, t)| target_dir(t, &dest).join(target_name(t)))
                .collect();
            for &i in &clashes {
                let t = &mut confirm.targets[i];
                let dir = target_dir(t, &dest).to_owned();
                let name = target_name(t).to_owned();
                let free = name.to_str().and_then(|n| {
                    (2..=999)
                        .filter_map(|k| crate::core::names::numbered(n, k))
                        .map(std::ffi::OsString::from)
                        .find(|c| !used.contains(&dir.join(c)) && !taken(&dir, c))
                });
                match free {
                    Some(new) => {
                        used.insert(dir.join(&new));
                        t.name = Some(new);
                    }
                    None => {
                        drop[i] = true;
                        confirm.refused.push(format!(
                            "{}: no free second name in the destination",
                            name.to_string_lossy()
                        ));
                    }
                }
            }
        }
    }
    let targets = std::mem::take(&mut confirm.targets);
    let nodes = std::mem::take(&mut confirm.nodes);
    confirm.total = 0;
    for ((t, n), gone) in targets.into_iter().zip(nodes).zip(drop) {
        if !gone {
            confirm.total += t.size;
            confirm.targets.push(t);
            confirm.nodes.push(n);
        }
    }
    if confirm.targets.is_empty() {
        return notice(
            "Nothing to do",
            vec![
                "All items were skipped: nothing will happen.".to_owned(),
                "Nothing was overwritten.".to_owned(),
            ],
        );
    }
    Dialog::Confirm(confirm)
}

/// The question for an undo: the conflict question if an old place is
/// taken again (not in a dry run, where nothing moved), else the
/// confirmation.
pub fn confirm_undo(u: crate::core::undo::Undo, dry_run: bool) -> Dialog {
    let ids = (0..u.targets.len() as u32).collect();
    confirm_back(confirm_of(u.action, ids, u.targets, Vec::new()), !dry_run)
}

/// `y` in the preview of renaming many items: a move of each changed item
/// to its new name in its own folder. Each must still be the item of the
/// preview (`changed since previewed`), checked by the engine right before
/// it acts.
pub fn confirm_renames(p: &crate::files::rename_many::Preview) -> Confirm {
    let dir = &p.batch.dir;
    let (mut nodes, mut targets) = (Vec::new(), Vec::new());
    for l in &p.lines {
        let (Some(new), Some(stamp)) = (&l.new, l.stamp) else {
            continue;
        };
        nodes.push(l.row);
        targets.push(Target {
            path: dir.join(OsStr::from_bytes(&l.old)),
            size: if stamp.dir { 0 } else { stamp.size },
            entries: 0,
            name: Some(OsStr::from_bytes(new).to_os_string()),
            to_dir: Some(dir.clone()),
            ident: Some((stamp.dev, stamp.ino)),
            stamp: Some((stamp, Since::Previewed)),
            keep: Vec::new(),
        });
    }
    let mut c = confirm_of(Action::Move, nodes, targets, Vec::new());
    c.dest = Some(dir.clone());
    c
}

/// A confirmation for targets that are complete already (undo, trash view).
fn confirm_of(
    action: Action,
    nodes: Vec<u32>,
    targets: Vec<Target>,
    refused: Vec<String>,
) -> Confirm {
    Confirm {
        action,
        total: targets.iter().map(|t| t.size).sum(),
        nodes,
        targets,
        refused,
        step: 1,
        typed: String::new(),
        dest: None,
        other_disk: false,
        size_known: false,
        stays: Vec::new(),
    }
}

/// Items that go back to their own folders: the conflict question if
/// one of those places is taken (when `check`), else the confirmation.
fn confirm_back(confirm: Confirm, check: bool) -> Dialog {
    let clashes = if check {
        clashes(&confirm.targets, Path::new(""))
    } else {
        Vec::new()
    };
    if clashes.is_empty() {
        return Dialog::Confirm(confirm);
    }
    Dialog::Conflict(Box::new(Conflict { confirm, clashes }))
}

/// The question for `R`, `D` or `E` in the trash view: each `(id, target)`
/// is checked by `guard` (refusals are shown); `refused` holds the rows
/// that cannot be done at all (like an unknown origin). Restore asks
/// first when an old place is taken (also in a dry run: the item really
/// is in the trash).
pub fn confirm_trash(
    action: Action,
    items: Vec<(u32, Target)>,
    mut refused: Vec<String>,
    guard: io::Result<Guard>,
) -> Option<Dialog> {
    if items.is_empty() && refused.is_empty() {
        return None;
    }
    let guard = match guard {
        Ok(g) => g,
        Err(e) => {
            return Some(notice(
                "Not possible",
                vec![
                    format!("Safety check not available: {e}"),
                    "Nothing will happen.".to_owned(),
                ],
            ));
        }
    };
    let (mut ids, mut targets) = (Vec::new(), Vec::new());
    for (id, t) in items {
        match guard.check(&t.path) {
            Ok(_) => {
                ids.push(id);
                targets.push(t);
            }
            Err(why) => {
                let name = t.path.file_name().unwrap_or(t.path.as_os_str());
                refused.push(format!("{}: {why}", name.to_string_lossy()));
            }
        }
    }
    if targets.is_empty() {
        let mut lines = vec!["Nothing will happen:".to_owned()];
        lines.extend(refused);
        return Some(notice("Refused", lines));
    }
    let c = confirm_of(action, ids, targets, refused);
    Some(match action {
        Action::Restore => confirm_back(c, true),
        _ => Dialog::Confirm(c),
    })
}

/// After a destination was picked: the confirmation, or why it cannot be.
pub fn confirm_destination(p: Picker, dest: PathBuf) -> Dialog {
    confirm_to(p.confirm, dest)
}

/// The confirmation of a copy or move into `dest` (a question first when
/// names clash there), or why it cannot be.
pub fn confirm_to(mut c: Confirm, dest: PathBuf) -> Dialog {
    let dev = |path: &Path| {
        rustix::fs::statx(
            rustix::fs::CWD,
            path,
            rustix::fs::AtFlags::empty(),
            rustix::fs::StatxFlags::MNT_ID,
        )
        .map(|s| s.stx_mnt_id)
        .ok()
    };
    let dest_mnt = dev(&dest);
    c.other_disk = c.action == Action::Copy
        || c.targets.iter().any(|t| {
            let src = t.path.parent().and_then(dev);
            src.is_none() || src != dest_mnt
        });
    if c.other_disk
        && let Ok(st) = rustix::fs::statvfs(&dest)
    {
        let free = st.f_bavail.saturating_mul(st.f_frsize);
        if free < c.total {
            return notice(
                "Not enough space",
                vec![
                    format!(
                        "Needs about {}, free on {}: {}.",
                        format_size(c.total),
                        dest.display(),
                        format_size(free)
                    ),
                    "Nothing will happen.".to_owned(),
                ],
            );
        }
    }
    let clashes = clashes(&c.targets, &dest);
    c.dest = Some(dest);
    if clashes.is_empty() {
        return Dialog::Confirm(c);
    }
    Dialog::Conflict(Box::new(Conflict {
        confirm: c,
        clashes,
    }))
}

/// Start the confirmed action with the real engine (log + trash from the
/// environment). If the log cannot be opened nothing starts.
pub fn start(c: Confirm, dry_run: bool) -> Result<Running, Box<Dialog>> {
    match Engine::from_env(dry_run) {
        Ok(engine) => Ok(start_with(engine, c)),
        Err(e) => Err(Box::new(notice(
            "Not possible",
            vec![
                format!("The action log cannot be opened: {e}"),
                "Nothing was done.".to_owned(),
            ],
        ))),
    }
}

pub fn start_with(engine: Engine, c: Confirm) -> Running {
    let cancel = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(delete::Progress::default());
    let dry_run = engine.dry_run();
    let (action, targets, dest) = (c.action, c.targets, c.dest);
    let total = targets.len();
    // A rename of many items has its own folder as destination.
    let back = dest.is_none() && targets.iter().any(|t| t.to_dir.is_some());
    let sizes = targets.iter().map(|t| t.size).collect();
    let size_known = c.size_known;
    let handle = {
        let (cancel, progress) = (Arc::clone(&cancel), Arc::clone(&progress));
        // Deep trees recurse; give the worker a big stack.
        thread::Builder::new()
            .stack_size(64 << 20)
            .spawn({
                let dest = dest.clone();
                // SIGTERM/SIGHUP stop the job like Esc and wait for it.
                let guard = crate::core::signals::job(Arc::clone(&cancel));
                move || {
                    let reports =
                        engine.run_to(action, &targets, dest.as_deref(), &cancel, &progress);
                    drop(guard);
                    reports
                }
            })
            .expect("start delete thread")
    };
    Running {
        action,
        progress,
        total,
        started: Instant::now(),
        dest,
        back,
        nodes: c.nodes,
        sizes,
        size_known,
        cancel,
        handle,
        dry_run,
    }
}

/// Wait for a job (call when `finished()`, or after `cancel()`), update the
/// tree, and return a dialog if something needs the user's attention.
pub fn finish(b: &mut Browser, job: Running) -> Option<Dialog> {
    let (dialog, message) = finish_with(job, &mut |a| {
        if !a.ids.is_empty() {
            b.remove_nodes(a.ids);
        }
    });
    b.message = Some(message);
    dialog
}

/// Gets the ids and paths that are gone and the paths that appeared.
pub type Apply<'a> = dyn FnMut(&Applied) + 'a;

/// What a finished job changed, for the view that started it.
pub struct Applied<'a> {
    pub action: Action,
    /// Ids and paths of the entries that are gone (none for a copy or a
    /// dry run).
    pub ids: &'a [u32],
    pub gone: &'a [PathBuf],
    /// Paths that appeared (move, copy, restore; none in a dry run).
    pub new: &'a [PathBuf],
    /// The reports of the items that were done (or would be, dry run).
    pub done: &'a [&'a Report],
    /// An undo job (items went back).
    pub back: bool,
}

/// Wait for a job and summarize it. `apply` gets the ids and paths of the
/// entries that are gone (none for a copy) and the paths that appeared
/// (move and copy); it is not called for a dry run. Returns the dialog
/// (if something needs attention) and the status line.
pub fn finish_with(job: Running, apply: &mut Apply) -> (Option<Dialog>, String) {
    let (action, dry_run, size_known) = (job.action, job.dry_run, job.size_known);
    let stopped = job.cancelling();
    // Undo jobs have no single destination: every item goes back.
    let back = job.back;
    let dest = job.dest.clone().unwrap_or_default();
    let (nodes, sizes, reports) = job.wait();
    let mut done = Vec::new();
    let mut done_paths = Vec::new();
    let mut new_paths = Vec::new();
    let mut done_reports = Vec::new();
    let mut done_size = 0;
    let mut problems = Vec::new();
    for ((&n, &size), r) in nodes.iter().zip(&sizes).zip(&reports) {
        match &r.outcome {
            Outcome::Done | Outcome::DryRun => {
                done.push(n);
                done_paths.push(r.path.clone());
                new_paths.extend(r.to.clone().filter(|_| action != Action::Trash));
                done_reports.push(r);
                done_size += size;
            }
            Outcome::Refused(why) | Outcome::Failed(why) | Outcome::Skipped(why) => {
                problems.push(format!("{}: {why}", r.path.display()));
            }
        }
        if let Some(e) = &r.log_error {
            problems.push(format!("{}: not logged: {e}", r.path.display()));
        }
    }
    let verb = match action {
        Action::Trash => "moved to the trash".to_owned(),
        Action::Delete => "deleted permanently".to_owned(),
        Action::Move if back => "moved back".to_owned(),
        Action::Move if renamed(&done_reports) => "renamed".to_owned(),
        Action::Move => format!("moved to {}", dest.display()),
        Action::Copy => format!("copied to {} (scan again to see the copy)", dest.display()),
        Action::Restore => "restored from the trash".to_owned(),
        Action::Empty => "deleted permanently from the trash".to_owned(),
    };
    if done.is_empty() && !problems.is_empty() {
        // Nothing happened: no "0 items (0 B) ..." that sounds like success.
        let refused = reports
            .iter()
            .all(|r| matches!(r.outcome, Outcome::Refused(_)));
        let (title, head) = nothing_done(action, refused, stopped, dry_run);
        let mut lines = vec![head.clone()];
        lines.extend(problems);
        if action == Action::Delete && !dry_run && !refused {
            lines.push(
                "Partly deleted folders show their old size until you scan again.".to_owned(),
            );
        }
        return (Some(notice(title, lines)), head);
    }
    // Without measured folder sizes the total would be too small: leave it out.
    let what = if size_known {
        format!(
            "{} ({})",
            crate::ui::count(done.len() as u64, "item", "items"),
            format_size(done_size)
        )
    } else {
        crate::ui::count(done.len() as u64, "item", "items")
    };
    let summary = if dry_run {
        apply(&Applied {
            action,
            ids: &[],
            gone: &[],
            new: &[],
            done: &done_reports,
            back,
        });
        format!("DRY-RUN: {what} would be {verb}; nothing was changed")
    } else {
        let (ids, gone): (&[u32], &[PathBuf]) = if action == Action::Copy {
            (&[], &[])
        } else {
            (&done, &done_paths)
        };
        apply(&Applied {
            action,
            ids,
            gone,
            new: &new_paths,
            done: &done_reports,
            back,
        });
        format!("{what} {verb}")
    };
    if problems.is_empty() {
        return (None, summary);
    }
    let mut lines = vec![summary, format!("{} failed:", problems.len())];
    lines.extend(problems);
    if action == Action::Delete && !dry_run {
        lines.push("Partly deleted folders show their old size until you scan again.".to_owned());
    }
    let head = lines[0].clone();
    (Some(notice("Not everything worked", lines)), head)
}

/// Every report is a move within its own folder.
fn renamed(done: &[&Report]) -> bool {
    !done.is_empty()
        && done
            .iter()
            .all(|r| r.to.as_deref().and_then(Path::parent) == r.path.parent())
}

/// Title and first line when no item was done at all.
fn nothing_done(
    action: Action,
    refused: bool,
    stopped: bool,
    dry_run: bool,
) -> (&'static str, String) {
    let past = match action {
        Action::Trash => "moved to the trash",
        Action::Delete => "fully deleted",
        Action::Move => "moved",
        Action::Copy => "copied",
        Action::Restore => "restored",
        Action::Empty => "deleted",
    };
    let (title, head) = if refused {
        ("Refused", "Refused: nothing happens".to_owned())
    } else if stopped {
        ("Stopped", format!("Stopped: nothing was {past}"))
    } else {
        ("Failed", format!("Failed: nothing was {past}"))
    };
    if dry_run {
        (title, format!("DRY-RUN: {head}"))
    } else {
        (title, head)
    }
}

fn notice(title: &str, lines: Vec<String>) -> Dialog {
    Dialog::Notice {
        title: title.to_owned(),
        lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::log::Log;
    use crate::storage::browser::ScanJob;
    use crate::storage::scan::{self, Options, Progress};
    use crate::testdir::TestDir;
    use std::fs;

    /// Copy (or move) the sandbox paths `rels` into `dest` up to the
    /// conflict question.
    fn conflict(t: &TestDir, action: Action, rels: &[&str], dest: &str) -> Dialog {
        let items = rels
            .iter()
            .enumerate()
            .map(|(i, r)| Item {
                id: i as u32,
                path: t.path(r),
                size: 1,
                entries: 1,
            })
            .collect();
        let guard = Ok(Guard::new(&t.path("home"), vec![]));
        let Some(Dialog::Picker(p)) = confirm_for(items, action, guard, false) else {
            panic!("expected the folder picker");
        };
        confirm_destination(*p, t.path(dest))
    }

    fn names(d: &Dialog) -> Vec<(String, Option<String>, u32)> {
        let Dialog::Confirm(c) = d else {
            panic!("expected a confirmation");
        };
        c.targets
            .iter()
            .zip(&c.nodes)
            .map(|(t, &n)| {
                let name = t.path.file_name().unwrap().to_string_lossy().into_owned();
                (
                    name,
                    t.name.as_ref().map(|n| n.to_string_lossy().into_owned()),
                    n,
                )
            })
            .collect()
    }

    #[test]
    fn existing_names_ask_first_links_count_and_nothing_is_followed() {
        let t = TestDir::new();
        for f in [
            "src/a.txt",
            "src/free.txt",
            "src/b",
            "other/a.txt",
            "dest/a.txt",
            "dest/a (2).txt",
        ] {
            t.write(f, b"x");
        }
        std::os::unix::fs::symlink(t.path("nowhere"), t.path("dest/b")).unwrap();
        let rels = ["src/a.txt", "src/free.txt", "src/b", "other/a.txt"];
        // No clash: straight to the confirmation, as before.
        assert!(matches!(
            conflict(&t, Action::Copy, &["src/free.txt"], "dest"),
            Dialog::Confirm(_)
        ));
        let Dialog::Conflict(c) = conflict(&t, Action::Copy, &rels, "dest") else {
            panic!("expected the conflict question");
        };
        // a.txt exists, b is a broken link there, the second a.txt repeats.
        assert_eq!(c.clashes, vec![0, 2, 3]);
        let kept = resolve_conflict(*c, Choice::KeepBoth);
        assert_eq!(
            names(&kept),
            [
                ("a.txt".into(), Some("a (3).txt".into()), 0),
                ("free.txt".into(), None, 1),
                ("b".into(), Some("b (2)".into()), 2),
                ("a.txt".into(), Some("a (4).txt".into()), 3),
            ]
        );
        let Dialog::Conflict(c) = conflict(&t, Action::Move, &rels, "dest") else {
            panic!("expected the conflict question");
        };
        let skipped = resolve_conflict(*c, Choice::Skip);
        assert_eq!(names(&skipped), [("free.txt".into(), None, 1)]);
        let Dialog::Confirm(c) = &skipped else {
            unreachable!()
        };
        assert_eq!(c.total, 1);
        // Everything skipped: nothing to confirm.
        let Dialog::Conflict(c) = conflict(&t, Action::Copy, &["src/a.txt"], "dest") else {
            panic!("expected the conflict question");
        };
        assert!(matches!(
            resolve_conflict(*c, Choice::Skip),
            Dialog::Notice { .. }
        ));
        // Nothing was created or followed while asking.
        assert!(!t.path("nowhere").exists());
        assert_eq!(fs::read_dir(t.path("dest")).unwrap().count(), 3);
    }

    fn scanned(t: &TestDir) -> Browser {
        let root = scan::open_root(&t.path("work"), &Options::default()).unwrap();
        let tree = scan::scan(root, &Options::default(), &Progress::default());
        Browser::new(ScanJob::finished(tree))
    }

    fn guard(t: &TestDir) -> io::Result<Guard> {
        fs::create_dir_all(t.path("home")).unwrap();
        Ok(Guard::new(&t.path("home"), vec![]))
    }

    fn engine(t: &TestDir, dry_run: bool) -> Engine {
        let log = Log::open(&t.path("state/log"), dry_run).unwrap();
        Engine::with(log, t.path("data"), guard(t).unwrap())
    }

    fn select(b: &mut Browser, name: &str) {
        let pos = {
            let tree = b.job.lock();
            b.view.iter().position(|&n| tree.name(n) == name.as_bytes())
        };
        b.selected = pos.expect("entry in view");
    }

    fn confirm(d: Option<Dialog>) -> Confirm {
        match d {
            Some(Dialog::Confirm(c)) => c,
            _ => panic!("expected a confirmation"),
        }
    }

    fn wait(b: &mut Browser, job: Running) -> Option<Dialog> {
        while !job.finished() {
            thread::sleep(std::time::Duration::from_millis(5));
        }
        finish(b, job)
    }

    #[test]
    fn trash_marked_entries_updates_tree() {
        let t = TestDir::new();
        t.write("work/big.bin", &[0u8; 20_000]);
        t.write("work/dir/inner.txt", b"x");
        t.write("work/keep.txt", b"k");
        let mut b = scanned(&t);
        let before = { b.job.lock().node(crate::storage::tree::ROOT).size };
        select(&mut b, "big.bin");
        b.toggle_mark();
        select(&mut b, "dir");
        b.toggle_mark();
        let c = confirm(prepare(&b, Action::Trash, guard(&t)));
        assert_eq!(c.targets.len(), 2);
        for target in &c.targets {
            t.checked(&target.path);
        }
        let removed = c.total;
        assert!(wait(&mut b, start_with(engine(&t, false), c)).is_none());
        assert!(!t.path("work/big.bin").exists() && !t.path("work/dir").exists());
        assert!(t.path("data/Trash/files/big.bin").exists());
        assert!(t.path("work/keep.txt").exists());
        assert_eq!(
            { b.job.lock().node(crate::storage::tree::ROOT).size },
            before - removed
        );
        assert!(b.marks.is_empty());
        assert!(b.message.as_deref().unwrap().contains("2 items"));
    }

    #[test]
    fn dry_run_keeps_files_and_tree() {
        let t = TestDir::new();
        t.write("work/a.txt", b"a");
        let mut b = scanned(&t);
        select(&mut b, "a.txt");
        let c = confirm(prepare(&b, Action::Delete, guard(&t)));
        t.checked(&c.targets[0].path);
        assert!(wait(&mut b, start_with(engine(&t, true), c)).is_none());
        assert!(t.path("work/a.txt").exists());
        assert_eq!(b.view.len(), 1);
        assert!(b.message.as_deref().unwrap().starts_with("DRY-RUN"));
    }

    #[test]
    fn refused_entries_are_listed_not_confirmed() {
        let t = TestDir::new();
        t.write("work/home-link-target.txt", b"x");
        let mut b = scanned(&t);
        select(&mut b, "home-link-target.txt");
        // A guard that protects the scanned directory's contents: refuse all.
        let g = Guard::new(&t.path("work/home-link-target.txt"), vec![]);
        match prepare(&b, Action::Delete, Ok(g)) {
            Some(Dialog::Notice { title, lines }) => {
                assert_eq!(title, "Refused");
                assert!(lines[1].contains("protected"), "{lines:?}");
            }
            _ => panic!("expected a refusal notice"),
        }
        let failing = prepare(&b, Action::Trash, Err(io::Error::other("no mount list")));
        assert!(matches!(failing, Some(Dialog::Notice { .. })));
        assert!(t.path("work/home-link-target.txt").exists());
    }

    #[test]
    fn nothing_done_never_sounds_like_success() {
        assert_eq!(
            nothing_done(Action::Copy, false, true, false),
            ("Stopped", "Stopped: nothing was copied".to_owned())
        );
        assert_eq!(
            nothing_done(Action::Move, true, false, true),
            ("Refused", "DRY-RUN: Refused: nothing happens".to_owned())
        );
    }

    #[test]
    fn refused_destination_shows_only_the_refusal() {
        let t = TestDir::new();
        t.write("work/f.txt", b"x");
        let mut b = scanned(&t);
        select(&mut b, "f.txt");
        let Some(Dialog::Picker(p)) = prepare(&b, Action::Move, guard(&t)) else {
            panic!("expected the destination picker");
        };
        let Dialog::Confirm(c) = confirm_destination(*p, PathBuf::from("/usr")) else {
            panic!("expected a confirmation");
        };
        match wait(&mut b, start_with(engine(&t, true), c)) {
            Some(Dialog::Notice { title, lines }) => {
                assert_eq!(title, "Refused");
                assert_eq!(lines[0], "DRY-RUN: Refused: nothing happens");
                assert!(lines[1].contains("/usr is protected"), "{lines:?}");
                assert!(!lines.iter().any(|l| l.contains("0 items")), "{lines:?}");
            }
            _ => panic!("expected a notice"),
        }
        assert!(t.path("work/f.txt").exists());
    }

    #[test]
    fn failures_are_reported_and_entry_stays() {
        let t = TestDir::new();
        t.write("work/gone.txt", b"x");
        let mut b = scanned(&t);
        select(&mut b, "gone.txt");
        let c = confirm(prepare(&b, Action::Delete, guard(&t)));
        // Removed behind our back: the engine fails for this item.
        fs::remove_file(t.checked(&t.path("work/gone.txt"))).unwrap();
        let dialog = wait(&mut b, start_with(engine(&t, false), c));
        match dialog {
            Some(Dialog::Notice { title, lines }) => {
                assert_eq!(title, "Failed");
                assert_eq!(lines[0], "Failed: nothing was fully deleted");
                assert!(lines[1].contains("gone.txt"), "{lines:?}");
            }
            _ => panic!("expected a failure notice"),
        }
        assert_eq!(
            b.view.len(),
            1,
            "a failed entry is not taken out of the tree"
        );
    }
}
