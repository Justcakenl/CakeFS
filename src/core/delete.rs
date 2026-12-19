//! Delete engine: moves items to the trash or deletes them permanently.
//!
//! Per top item: fresh safety check (new mount list) -> log the intent ->
//! act -> log the outcome. Permanent deletion works on directory file
//! descriptors (`openat`/`unlinkat` with `O_NOFOLLOW`): symlinks are removed
//! as links and never followed, and directories on another mount or
//! subvolume are skipped and reported, never entered.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};

use rustix::fs::{AtFlags, statx, unlinkat};
use rustix::io::Errno;

use crate::core::fsops::{self, FsId, NOFOLLOW, STAT_MASK};
use crate::core::log::{Action, Log};
use crate::core::names;
use crate::core::safety::{self, Guard};
use crate::core::transfer;
use crate::core::trash::Trash;

/// One item to act on, as shown in the UI.
#[derive(Clone, Debug)]
pub struct Target {
    pub path: PathBuf,
    pub size: u64,
    /// Files and directories in this item according to the scan (the item
    /// included); used in progress messages. 0 = unknown.
    pub entries: u64,
    /// Move/copy: another name in the destination ("keep both").
    pub name: Option<OsString>,
    /// Move/restore: this item's own destination folder (undo puts items
    /// back into different folders); `None` = the job's destination.
    pub to_dir: Option<PathBuf>,
    /// Undo: (device, inode) the item had right after the action. If it
    /// changed since, the item is refused.
    pub ident: Option<(u64, u64)>,
    /// Duplicate files and the clipboard: what the item was when it was
    /// compared or put on the clipboard. If it differs now (also in a dry
    /// run), the item is refused ("changed since ...").
    pub stamp: Option<(Stamp, Since)>,
    /// Duplicate files: the copies of its group that stay, as they were
    /// compared. If one is gone or differs now, the item is refused (and,
    /// checked before the first item, the whole action).
    pub keep: Vec<(PathBuf, Stamp)>,
}

/// Why an item is refused when a copy that should stay changed.
const KEEP_CHANGED: &str = "a copy that should stay changed since compared; nothing was done";

/// True when every copy that should stay is still what was compared.
fn kept(keep: &[(PathBuf, Stamp)]) -> bool {
    keep.iter().all(|(p, s)| Stamp::now(p) == Some(*s))
}

/// A file as it was looked at: device, inode, size and modification time
/// (seconds, nanoseconds). Another file, or new content, differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stamp {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime: (i64, u32),
    /// A folder: only device and inode count (its size and time change
    /// with every entry in it).
    pub dir: bool,
}

/// When a [`Stamp`] was taken; says why an item that differs is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Since {
    /// Duplicate files (Storage `F`).
    Compared,
    /// The clipboard of Files: `C`.
    Copied,
    /// The clipboard of Files: `M`.
    Cut,
    /// Renaming many items (`r` with marks): the preview.
    Previewed,
}

impl Since {
    pub fn word(self) -> &'static str {
        match self {
            Since::Compared => "compared",
            Since::Copied => "copied",
            Since::Cut => "cut",
            Since::Previewed => "previewed",
        }
    }
}

/// The `statx` fields a [`Stamp`] needs.
pub const STAMP_MASK: rustix::fs::StatxFlags = STAT_MASK
    .union(rustix::fs::StatxFlags::SIZE)
    .union(rustix::fs::StatxFlags::MTIME);

impl Stamp {
    /// From a `statx` made with [`STAMP_MASK`]; `None` when the kernel left
    /// a field out (never a guess).
    pub fn of(st: &rustix::fs::Statx) -> Option<Stamp> {
        let got = rustix::fs::StatxFlags::from_bits_retain(st.stx_mask);
        got.contains(STAMP_MASK).then(|| Stamp {
            dev: fsops::dev(st),
            ino: st.stx_ino,
            size: st.stx_size,
            mtime: (st.stx_mtime.tv_sec, st.stx_mtime.tv_nsec),
            dir: rustix::fs::FileType::from_raw_mode(st.stx_mode.into())
                == rustix::fs::FileType::Directory,
        })
    }

    /// Whether `now` is still this item: a folder by device and inode, any
    /// other item by the whole stamp.
    pub fn same_item(&self, now: &Stamp) -> bool {
        if self.dir {
            now.dir && (now.dev, now.ino) == (self.dev, self.ino)
        } else {
            self == now
        }
    }

    /// [`Stamp::now`] for many paths: one open folder for a run of paths
    /// in the same folder.
    pub fn now_all<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Vec<Option<Stamp>> {
        let mut open: Option<(&Path, Option<rustix::fd::OwnedFd>)> = None;
        paths
            .into_iter()
            .map(|p| {
                let (parent, name) = fsops::split(p).ok()?;
                if open.as_ref().is_none_or(|(dir, _)| *dir != parent) {
                    open = Some((parent, fsops::open_dir_strict(parent).ok()));
                }
                let fd = open.as_ref()?.1.as_ref()?;
                Stamp::of(&statx(fd, name, NOFOLLOW, STAMP_MASK).ok()?)
            })
            .collect()
    }

    /// The stamp of `path` itself now (never through a symlink).
    pub fn now(path: &Path) -> Option<Stamp> {
        let (parent, name) = fsops::split(path).ok()?;
        let fd = fsops::open_dir_strict(parent).ok()?;
        Stamp::of(&statx(&fd, name, NOFOLLOW, STAMP_MASK).ok()?)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// `--dry-run`: logged, nothing changed.
    DryRun,
    /// Stopped by the safety guard before anything happened.
    Refused(String),
    /// Tried and failed (possibly partly done for permanent deletion).
    Failed(String),
    /// Not started (cancelled, or the log stopped working).
    Skipped(String),
}

#[derive(Debug)]
pub struct Report {
    pub path: PathBuf,
    /// Move/copy/restore: the full path in the destination; trash: the
    /// path in the trash.
    pub to: Option<PathBuf>,
    /// (device, inode) at `to` right after the action (move, trash).
    pub ident: Option<(u64, u64)>,
    pub outcome: Outcome,
    /// The action happened but its outcome could not be logged.
    pub log_error: Option<String>,
}

/// Live counter for the UI.
#[derive(Debug, Default)]
pub struct Progress {
    pub done_items: AtomicU64,
    pub removed_entries: AtomicU64,
    /// Move/copy: bytes to copy, copied and compared so far.
    pub bytes_total: AtomicU64,
    pub bytes_done: AtomicU64,
    pub bytes_verified: AtomicU64,
    /// Current step of a move/copy, see [`phase`].
    pub phase: AtomicU8,
}

/// Steps of a move/copy for the progress display.
pub mod phase {
    pub const START: u8 = 0;
    pub const COPY: u8 = 1;
    pub const VERIFY: u8 = 2;
    pub const REMOVE: u8 = 3;
}

pub struct Engine {
    log: Log,
    trash: Trash,
    /// Fixed guard for tests; `None` = fresh system guard per item.
    guard: Option<Guard>,
}

impl Engine {
    /// The real engine: log and trash at the standard locations.
    pub fn from_env(dry_run: bool) -> io::Result<Engine> {
        let log = Log::open_default(dry_run)?;
        let data_home =
            Trash::data_home(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"))
                .ok_or_else(|| io::Error::other("no HOME: trash location unknown"))?;
        Ok(Engine {
            log,
            trash: Trash::new(data_home),
            guard: None,
        })
    }

    #[cfg(test)]
    pub fn with(log: Log, data_home: PathBuf, guard: Guard) -> Engine {
        Engine {
            log,
            trash: Trash::new(data_home),
            guard: Some(guard),
        }
    }

    pub fn dry_run(&self) -> bool {
        self.log.dry_run()
    }

    /// Trash or delete every target, see [`Engine::run_to`].
    #[cfg(test)]
    pub fn run(
        &self,
        action: Action,
        targets: &[Target],
        cancel: &AtomicBool,
        progress: &Progress,
    ) -> Vec<Report> {
        self.run_to(action, targets, None, cancel, progress)
    }

    /// Act on every target in order (`dest` = target directory for a move
    /// or copy). Never stops on an item error; stops starting new items when
    /// `cancel` is set or the log fails.
    pub fn run_to(
        &self,
        action: Action,
        targets: &[Target],
        dest: Option<&Path>,
        cancel: &AtomicBool,
        progress: &Progress,
    ) -> Vec<Report> {
        let mut reports = Vec::with_capacity(targets.len());
        let mut stop: Option<String> = None;
        // Duplicate files: all copies that stay are checked before anything
        // happens; one changed refuses the whole action.
        if !targets.iter().all(|t| kept(&t.keep)) {
            return targets
                .iter()
                .map(|t| {
                    progress.done_items.fetch_add(1, Relaxed);
                    Report {
                        path: t.path.clone(),
                        to: None,
                        ident: None,
                        outcome: Outcome::Refused(KEEP_CHANGED.to_owned()),
                        log_error: None,
                    }
                })
                .collect();
        }
        for t in targets {
            if stop.is_none() && cancel.load(Relaxed) {
                stop = Some("stopped".to_owned());
            }
            let report = match &stop {
                Some(why) => Report {
                    path: t.path.clone(),
                    to: None,
                    ident: None,
                    outcome: Outcome::Skipped(why.clone()),
                    log_error: None,
                },
                None => self.one(action, t, dest, cancel, progress, &mut stop),
            };
            progress.done_items.fetch_add(1, Relaxed);
            reports.push(report);
        }
        reports
    }

    fn one(
        &self,
        action: Action,
        t: &Target,
        dest: Option<&Path>,
        cancel: &AtomicBool,
        progress: &Progress,
        stop: &mut Option<String>,
    ) -> Report {
        let mut to_path: Option<PathBuf> = None;
        let report = |outcome, log_error, to: &Option<PathBuf>| Report {
            path: t.path.clone(),
            to: to.clone(),
            ident: None,
            outcome,
            log_error,
        };
        // 1. Safety check right before acting, with a fresh mount list.
        let fresh;
        let guard = match &self.guard {
            Some(g) => g,
            None => match Guard::from_system() {
                Ok(g) => {
                    fresh = g;
                    &fresh
                }
                Err(e) => {
                    let why = format!("safety check not available: {e}");
                    return report(Outcome::Refused(why), None, &None);
                }
            },
        };
        // A copy leaves the original in place: it only has to resolve. Every
        // other action removes it from where it is: full check.
        let checked = match action {
            Action::Copy => safety::resolve(&t.path),
            _ => guard.check(&t.path),
        };
        let path = match checked {
            Ok(p) => p,
            Err(r) => return report(Outcome::Refused(r.to_string()), None, &None),
        };
        // Undo and the trash view: only the very item that was shown.
        if let Some(id) = t.ident
            && !self.log.dry_run()
            && identity(&path) != Some(id)
        {
            let why = "it changed or is gone in the meantime; nothing was done".to_owned();
            return report(Outcome::Refused(why), None, &None);
        }
        // Duplicate files and the clipboard: only the very item that was
        // compared or put on the clipboard.
        if let Some((s, since)) = t.stamp
            && !Stamp::now(&path).is_some_and(|now| s.same_item(&now))
        {
            let why = format!("changed since {}; nothing was done", since.word());
            return report(Outcome::Refused(why), None, &None);
        }
        // And again right before this item: a copy that stays may have
        // changed while earlier items were moved. The rest is not started.
        if !kept(&t.keep) {
            *stop = Some("a copy that should stay changed since compared".to_owned());
            return report(Outcome::Refused(KEEP_CHANGED.to_owned()), None, &None);
        }
        let with_dest = matches!(action, Action::Move | Action::Copy | Action::Restore);
        match (with_dest, t.to_dir.as_deref().or(dest)) {
            (true, Some(d)) => match guard.check_destination(d) {
                Ok(d) => match dest_name(&path, t.name.as_deref()) {
                    Ok(name) => to_path = Some(d.join(name)),
                    Err(why) => return report(Outcome::Refused(why), None, &None),
                },
                Err(r) => {
                    let why = format!("destination: {r}");
                    return report(Outcome::Refused(why), None, &None);
                }
            },
            (true, None) => {
                return report(Outcome::Refused("no destination".to_owned()), None, &None);
            }
            (false, _) => {}
        }
        if action == Action::Restore
            && let Some(dir) = to_path.as_deref().and_then(Path::parent)
            && let Err(why) = self.trash.restore_allowed(&path, dir)
        {
            return report(Outcome::Refused(why), None, &None);
        }
        // 2. Intent on disk first; no log = no action, and no further items.
        let planned = match self.log.plan_to(action, &path, to_path.as_deref(), t.size) {
            Ok(p) => p,
            Err(e) => {
                *stop = Some(format!("not done: the action log does not work ({e})"));
                let why = format!("the action log does not work ({e}); nothing was done");
                return report(Outcome::Failed(why), None, &None);
            }
        };
        // 3. Act (or not, in dry-run) on the checked path only.
        let result = if self.log.dry_run() {
            Ok(())
        } else {
            match action {
                Action::Trash => self.trash.put(&path).map(|p| to_path = Some(p)),
                Action::Delete => remove_tree(&path, t.entries, cancel, progress),
                Action::Move | Action::Copy => {
                    let to = to_path.as_deref().expect("checked above");
                    transfer::transfer(action, &path, to, cancel, progress)
                }
                Action::Restore => {
                    let to = to_path.as_deref().expect("checked above");
                    self.trash.restore(&path, to)
                }
                Action::Empty => self.trash.empty(&path, cancel, progress),
            }
        };
        // 4. Outcome; a logging error is shown but does not hide the result.
        let log_error = planned
            .finish(result.as_ref().map(|_| ()).map_err(String::as_str))
            .err()
            .map(|e| e.to_string());
        let outcome = match result {
            Ok(()) if self.log.dry_run() => Outcome::DryRun,
            Ok(()) => Outcome::Done,
            Err(e) => Outcome::Failed(e),
        };
        let mut r = report(outcome, log_error, &to_path);
        if r.outcome == Outcome::Done && matches!(action, Action::Trash | Action::Move) {
            r.ident = to_path.as_deref().and_then(identity);
        }
        r
    }
}

/// (device, inode) of `path` itself (never through a symlink).
pub fn identity(path: &Path) -> Option<(u64, u64)> {
    let (parent, name) = fsops::split(path).ok()?;
    let fd = fsops::open_dir_strict(parent).ok()?;
    let st = statx(&fd, name, NOFOLLOW, STAT_MASK).ok()?;
    Some((fsops::dev(&st), st.stx_ino))
}

/// The name in the destination: the item's own name, or the checked
/// "keep both" name.
fn dest_name<'a>(path: &'a Path, name: Option<&'a OsStr>) -> Result<&'a OsStr, String> {
    match name {
        None => path.file_name().ok_or_else(|| "no name".to_owned()),
        Some(n) => match n.to_str().map(names::check) {
            Some(Ok(())) => Ok(n),
            _ => Err(format!("not a valid new name: {}", n.to_string_lossy())),
        },
    }
}

/// Errors inside a tree: a count and the first few messages.
#[derive(Default)]
struct Problems {
    count: usize,
    first: Vec<String>,
}

impl Problems {
    fn add(&mut self, name: &OsStr, what: impl std::fmt::Display) {
        self.count += 1;
        if self.first.len() < 3 {
            self.first
                .push(format!("{}: {what}", name.to_string_lossy()));
        }
    }
}

/// Permanently delete `path` (checked by the guard). A symlink or file is
/// unlinked; a directory is emptied and removed without following symlinks
/// or entering other mounts.
pub(crate) fn remove_tree(
    path: &Path,
    total: u64,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Result<(), String> {
    let (parent, name) = fsops::split(path).map_err(|e| e.to_string())?;
    let pfd = fsops::open_dir_strict(parent).map_err(|e| format!("cannot open folder: {e}"))?;
    remove_at(&pfd, name, None, total, cancel, progress)
}

/// Remove `name` in the open directory `pfd`. With `expect` = (inode,
/// device) it only removes that exact item: something else with the same
/// name is left alone.
pub(crate) fn remove_at(
    pfd: &OwnedFd,
    name: &OsStr,
    expect: Option<(u64, u64)>,
    total: u64,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Result<(), String> {
    let before = progress.removed_entries.load(Relaxed);
    let st = statx(pfd, name, NOFOLLOW, STAT_MASK).map_err(|e| e.to_string())?;
    if expect.is_some_and(|id| id != (st.stx_ino, fsops::dev(&st))) {
        return Err("was not made by this program; nothing deleted".to_owned());
    }
    if !fsops::is_dir(&st) {
        unlinkat(pfd, name, AtFlags::empty()).map_err(|e| e.to_string())?;
        progress.removed_entries.fetch_add(1, Relaxed);
        return Ok(());
    }
    if fsops::is_mount_root(&st) {
        return Err("is a mount point; nothing deleted".to_owned());
    }
    let top = FsId::of(&st);
    let dfd = fsops::open_same_dir(pfd, name, &st)?;
    let mut problems = Problems::default();
    empty_dir(&dfd, top, cancel, progress, &mut problems);
    drop(dfd);
    if cancel.load(Relaxed) {
        let removed = progress.removed_entries.load(Relaxed) - before;
        return Err(if total > 0 {
            format!("stopped; {removed} of {total} entries deleted")
        } else {
            format!("stopped; {removed} entries deleted")
        });
    }
    if problems.count == 0 {
        match unlinkat(pfd, name, AtFlags::REMOVEDIR) {
            Ok(()) => {
                progress.removed_entries.fetch_add(1, Relaxed);
                return Ok(());
            }
            Err(e) => problems.add(name, e),
        }
    }
    Err(format!(
        "{} entries not deleted (e.g. {})",
        problems.count,
        problems.first.join("; ")
    ))
}

/// Remove everything inside `dir`. Problems are collected, the rest goes on.
fn empty_dir(
    dir: &OwnedFd,
    top: FsId,
    cancel: &AtomicBool,
    progress: &Progress,
    problems: &mut Problems,
) {
    // Read all names first: never modify a directory while listing it.
    let names = match fsops::list_names(dir) {
        Ok(n) => n,
        Err(e) => {
            problems.add(OsStr::new("."), format!("cannot read folder: {e}"));
            return;
        }
    };
    for name in names {
        if cancel.load(Relaxed) {
            return;
        }
        let st = match statx(dir, &name, NOFOLLOW, STAT_MASK) {
            Ok(st) => st,
            Err(Errno::NOENT) => continue,
            Err(e) => {
                problems.add(&name, e);
                continue;
            }
        };
        if fsops::is_dir(&st) {
            if fsops::is_mount_root(&st) || FsId::of(&st) != top {
                problems.add(&name, "other disk or subvolume, skipped");
                continue;
            }
            match fsops::open_same_dir(dir, &name, &st) {
                Ok(child) => {
                    empty_dir(&child, top, cancel, progress, problems);
                    drop(child);
                    if cancel.load(Relaxed) {
                        return;
                    }
                    remove_entry(dir, &name, AtFlags::REMOVEDIR, progress, problems);
                }
                Err(e) => problems.add(&name, e),
            }
        } else {
            remove_entry(dir, &name, AtFlags::empty(), progress, problems);
        }
    }
}

fn remove_entry(
    dir: &OwnedFd,
    name: &OsStr,
    flags: AtFlags,
    progress: &Progress,
    problems: &mut Problems,
) {
    match unlinkat(dir, name, flags) {
        Ok(()) | Err(Errno::NOENT) => {
            progress.removed_entries.fetch_add(1, Relaxed);
        }
        // A non-empty subdirectory already has its own problems reported.
        Err(Errno::NOTEMPTY) => {}
        Err(e) => problems.add(name, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// Engine whose guard protects a fake home inside the sandbox and whose
    /// trash and log live in the sandbox.
    fn engine(t: &TestDir, dry_run: bool) -> Engine {
        fs::create_dir_all(t.path("home")).unwrap();
        let log = Log::open(&t.path("state/log"), dry_run).unwrap();
        let guard = Guard::new(&t.path("home"), vec![t.path("mnt")]);
        Engine::with(log, t.path("data"), guard)
    }

    fn target(t: &TestDir, rel: &str) -> Target {
        let path = t.path(rel);
        t.checked(&path);
        Target {
            path,
            size: 7,
            entries: 0,
            name: None,
            to_dir: None,
            ident: None,
            stamp: None,
            keep: Vec::new(),
        }
    }

    fn run(e: &Engine, action: Action, targets: &[Target]) -> Vec<Report> {
        e.run(
            action,
            targets,
            &AtomicBool::new(false),
            &Progress::default(),
        )
    }

    fn log_lines(t: &TestDir) -> Vec<String> {
        fs::read_to_string(t.path("state/log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// A tree with nested dirs, a symlink to a file outside the item, and a
    /// symlink to a directory outside the item.
    fn sample(t: &TestDir) {
        t.write("outside/keep.txt", b"keep");
        t.write("item/a/b/c.txt", b"c");
        t.write("item/top.txt", b"t");
        symlink(t.path("outside/keep.txt"), t.path("item/a/file-link")).unwrap();
        symlink(t.path("outside"), t.path("item/dir-link")).unwrap();
    }

    fn run_to(e: &Engine, action: Action, targets: &[Target], dest: &Path) -> Vec<Report> {
        e.run_to(
            action,
            targets,
            Some(dest),
            &AtomicBool::new(false),
            &Progress::default(),
        )
    }

    fn named(t: &TestDir, rel: &str, name: &str) -> Target {
        Target {
            name: Some(name.into()),
            ..target(t, rel)
        }
    }

    #[test]
    fn a_stamped_item_that_changed_is_refused_also_in_a_dry_run() {
        let t = TestDir::new();
        t.write("home/dup.txt", b"content");
        let path = t.path("home/dup.txt");
        let stamp = Stamp::now(&path).unwrap();
        assert_eq!(stamp.size, 7);
        // New content, same size, another time: not what was compared.
        t.write("home/dup.txt", b"CONTENT");
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        let stamped = Target {
            stamp: Some((stamp, Since::Compared)),
            ..target(&t, "home/dup.txt")
        };
        for dry_run in [true, false] {
            let e = engine(&t, dry_run);
            let r = run(&e, Action::Trash, std::slice::from_ref(&stamped));
            assert!(
                matches!(&r[0].outcome, Outcome::Refused(w) if w.contains("changed since compared")),
                "{:?}",
                r[0].outcome
            );
            assert!(path.exists());
        }
        assert!(log_lines(&t).is_empty(), "refused before the log");
        // The stamp as it is now: done.
        let fresh = Target {
            stamp: Stamp::now(&path).map(|s| (s, Since::Compared)),
            ..stamped
        };
        let e = engine(&t, false);
        assert_eq!(run(&e, Action::Trash, &[fresh])[0].outcome, Outcome::Done);
        assert!(!path.exists());
    }

    #[test]
    fn now_all_is_now_for_each_path_and_never_follows_a_link() {
        let t = TestDir::new();
        t.write("a/1", b"1");
        t.write("a/2", b"22");
        t.write("b/3", b"333");
        symlink(t.path("a/1"), t.path("b/link")).unwrap();
        let paths = ["a/1", "a/2", "b/3", "b/link", "b/gone", "a/1"].map(|p| t.path(p));
        let all = Stamp::now_all(paths.iter().map(PathBuf::as_path));
        let one: Vec<_> = paths.iter().map(|p| Stamp::now(p)).collect();
        assert_eq!(all, one);
        assert!(all[4].is_none() && all[3].is_some());
        assert_ne!(all[3].unwrap().ino, all[0].unwrap().ino, "the link itself");
    }

    #[test]
    fn a_copy_that_should_stay_and_changed_refuses_the_whole_action() {
        let t = TestDir::new();
        for name in ["home/a.txt", "home/b.txt", "home/keep.txt"] {
            t.write(name, b"same");
        }
        let keep = vec![(
            t.path("home/keep.txt"),
            Stamp::now(&t.path("home/keep.txt")).unwrap(),
        )];
        let marked = |name: &str| Target {
            stamp: Stamp::now(&t.path(name)).map(|s| (s, Since::Compared)),
            keep: keep.clone(),
            ..target(&t, name)
        };
        let targets = [marked("home/a.txt"), marked("home/b.txt")];
        // The copy that should stay is gone (or another file): nothing at
        // all is done, also in a dry run, and nothing is logged.
        fs::remove_file(t.path("home/keep.txt")).unwrap();
        for dry_run in [true, false] {
            let e = engine(&t, dry_run);
            let r = run(&e, Action::Trash, &targets);
            assert_eq!(r.len(), 2);
            for r in &r {
                assert!(
                    matches!(&r.outcome, Outcome::Refused(w) if w.starts_with("a copy that should stay changed since compared")),
                    "{:?}",
                    r.outcome
                );
            }
        }
        t.write("home/keep.txt", b"same"); // same content, another inode
        let r = run(&engine(&t, false), Action::Trash, &targets);
        assert!(r.iter().all(|r| matches!(r.outcome, Outcome::Refused(_))));
        assert!(t.path("home/a.txt").exists() && t.path("home/b.txt").exists());
        assert!(log_lines(&t).is_empty(), "refused before the log");
        // Unchanged: both go, the kept copy stays.
        let keep = vec![(
            t.path("home/keep.txt"),
            Stamp::now(&t.path("home/keep.txt")).unwrap(),
        )];
        let targets: Vec<Target> = targets
            .into_iter()
            .map(|x| Target {
                keep: keep.clone(),
                ..x
            })
            .collect();
        let r = run(&engine(&t, false), Action::Trash, &targets);
        assert!(r.iter().all(|r| r.outcome == Outcome::Done), "{r:?}");
        assert!(t.path("home/keep.txt").exists());
    }

    #[test]
    fn keep_both_uses_the_new_name_and_logs_the_full_destination() {
        let t = TestDir::new();
        let e = engine(&t, false);
        t.write("src/item.txt", b"new");
        t.write("dest/item.txt", b"old");
        let r = run_to(
            &e,
            Action::Copy,
            &[named(&t, "src/item.txt", "item (2).txt")],
            &t.path("dest"),
        );
        assert_eq!(r[0].outcome, Outcome::Done);
        assert_eq!(
            r[0].to.as_deref(),
            Some(t.path("dest/item (2).txt").as_path())
        );
        assert_eq!(fs::read(t.path("dest/item (2).txt")).unwrap(), b"new");
        assert_eq!(fs::read(t.path("dest/item.txt")).unwrap(), b"old");
        let r = run_to(
            &e,
            Action::Move,
            &[named(&t, "src/item.txt", "moved.txt")],
            &t.path("dest"),
        );
        assert_eq!(r[0].outcome, Outcome::Done);
        assert!(!t.path("src/item.txt").exists());
        assert_eq!(fs::read(t.path("dest/moved.txt")).unwrap(), b"new");
        let log = log_lines(&t);
        let to = format!("to=\"{}\"", t.path("dest/item (2).txt").display());
        assert!(log[0].contains(&to), "{}", log[0]);
        assert!(log[2].contains("moved.txt"), "{}", log[2]);
    }

    #[test]
    fn a_name_that_appears_after_the_question_is_never_overwritten() {
        let t = TestDir::new();
        let e = engine(&t, false);
        t.write("src/item.txt", b"new");
        // The name was free when asked; now it exists (file, broken link).
        t.write("dest/item.txt", b"old");
        t.write("dest/item (2).txt", b"old 2");
        symlink(t.path("nowhere"), t.path("dest/link")).unwrap();
        let dest = t.path("dest");
        for (action, target) in [
            (Action::Move, target(&t, "src/item.txt")),
            (Action::Copy, target(&t, "src/item.txt")),
            (Action::Move, named(&t, "src/item.txt", "item (2).txt")),
            (Action::Copy, named(&t, "src/item.txt", "item (2).txt")),
            (Action::Move, named(&t, "src/item.txt", "link")),
        ] {
            let r = run_to(&e, action, &[target], &dest);
            let Outcome::Failed(why) = &r[0].outcome else {
                panic!("{action:?}: {:?}", r[0].outcome);
            };
            assert!(why.contains("already exists"), "{why}");
        }
        assert_eq!(fs::read(t.path("dest/item.txt")).unwrap(), b"old");
        assert_eq!(fs::read(t.path("dest/item (2).txt")).unwrap(), b"old 2");
        assert_eq!(fs::read(t.path("src/item.txt")).unwrap(), b"new");
        assert!(
            fs::symlink_metadata(t.path("dest/link"))
                .unwrap()
                .is_symlink()
        );
        assert!(!t.path("nowhere").exists(), "the link was not followed");
    }

    #[test]
    fn bad_new_names_and_targets_inside_the_item_are_refused() {
        let t = TestDir::new();
        let e = engine(&t, false);
        t.write("src/item.txt", b"x");
        t.write("src/folder/sub/f", b"f");
        for bad in ["../up", "a/b", "", "..", "new\nline"] {
            let r = run_to(
                &e,
                Action::Copy,
                &[named(&t, "src/item.txt", bad)],
                &t.path("src"),
            );
            assert!(
                matches!(r[0].outcome, Outcome::Refused(_)),
                "{bad:?}: {:?}",
                r[0].outcome
            );
        }
        assert!(log_lines(&t).is_empty(), "refused before the log");
        // Into its own subfolder, also under another name.
        let r = run_to(
            &e,
            Action::Move,
            &[named(&t, "src/folder", "folder (2)")],
            &t.path("src/folder/sub"),
        );
        let Outcome::Failed(why) = &r[0].outcome else {
            panic!("{:?}", r[0].outcome);
        };
        assert!(why.contains("inside the item itself"), "{why}");
        assert!(t.path("src/folder/sub/f").exists());
        assert!(!t.path("src/folder/sub/folder (2)").exists());
    }

    #[test]
    fn undo_moves_back_only_the_same_item() {
        let t = TestDir::new();
        let e = engine(&t, false);
        t.write("src/item.txt", b"data");
        fs::create_dir_all(t.path("dest")).unwrap();
        let r = run_to(
            &e,
            Action::Move,
            &[target(&t, "src/item.txt")],
            &t.path("dest"),
        );
        assert_eq!(r[0].outcome, Outcome::Done);
        let moved = t.path("dest/item.txt");
        let ident = r[0].ident;
        assert_eq!(ident, identity(&moved));
        // The undo target, as `undo::Undo::of_job` builds it.
        let back = Target {
            path: moved.clone(),
            size: 0,
            entries: 0,
            name: Some("item.txt".into()),
            to_dir: Some(t.path("src")),
            ident,
            stamp: None,
            keep: Vec::new(),
        };
        // Another item with that name: refused, untouched.
        let wrong = Target {
            ident: Some((0, 0)),
            stamp: None,
            keep: Vec::new(),
            ..back.clone()
        };
        let r = e.run_to(
            Action::Move,
            &[wrong],
            None,
            &AtomicBool::new(false),
            &Progress::default(),
        );
        assert!(
            matches!(&r[0].outcome, Outcome::Refused(w) if w.contains("changed")),
            "{:?}",
            r[0].outcome
        );
        assert!(moved.exists() && !t.path("src/item.txt").exists());
        let r = e.run_to(
            Action::Move,
            &[back],
            None,
            &AtomicBool::new(false),
            &Progress::default(),
        );
        assert_eq!(r[0].outcome, Outcome::Done);
        assert_eq!(fs::read(t.path("src/item.txt")).unwrap(), b"data");
        assert!(!moved.exists());
    }

    #[test]
    fn dry_run_keep_both_changes_nothing() {
        let t = TestDir::new();
        let e = engine(&t, true);
        t.write("src/item.txt", b"new");
        t.write("dest/item.txt", b"old");
        let r = run_to(
            &e,
            Action::Move,
            &[named(&t, "src/item.txt", "item (2).txt")],
            &t.path("dest"),
        );
        assert_eq!(r[0].outcome, Outcome::DryRun);
        assert!(t.path("src/item.txt").exists() && !t.path("dest/item (2).txt").exists());
        let log = log_lines(&t);
        assert!(
            log[0].contains("DRY-RUN") && log[0].contains("item (2).txt"),
            "{}",
            log[0]
        );
    }

    #[test]
    fn permanent_delete_removes_tree_but_not_link_targets() {
        let t = TestDir::new();
        sample(&t);
        let e = engine(&t, false);
        let r = run(&e, Action::Delete, &[target(&t, "item")]);
        assert_eq!(r[0].outcome, Outcome::Done, "{r:?}");
        assert!(!t.path("item").exists());
        assert_eq!(fs::read(t.path("outside/keep.txt")).unwrap(), b"keep");
        let l = log_lines(&t);
        assert_eq!(l.len(), 2);
        assert!(l[0].contains(" DELETE PLAN size=7 path=") && l[0].ends_with("/item"));
        assert!(l[1].contains(" DELETE OK "));
    }

    #[test]
    fn symlink_as_item_removes_only_the_link() {
        let t = TestDir::new();
        sample(&t);
        let e = engine(&t, false);
        let r = run(&e, Action::Delete, &[target(&t, "item/dir-link")]);
        assert_eq!(r[0].outcome, Outcome::Done);
        assert!(fs::symlink_metadata(t.path("item/dir-link")).is_err());
        assert!(t.path("outside/keep.txt").exists());
    }

    #[test]
    fn trash_moves_items_and_logs() {
        let t = TestDir::new();
        sample(&t);
        let e = engine(&t, false);
        let r = run(
            &e,
            Action::Trash,
            &[target(&t, "item"), target(&t, "outside/keep.txt")],
        );
        assert!(r.iter().all(|r| r.outcome == Outcome::Done), "{r:?}");
        assert!(!t.path("item").exists());
        assert!(t.path("data/Trash/files/item/a/b/c.txt").exists());
        assert!(t.path("data/Trash/info/keep.txt.trashinfo").exists());
        assert_eq!(log_lines(&t).len(), 4);
    }

    #[test]
    fn dry_run_changes_nothing_but_logs() {
        let t = TestDir::new();
        sample(&t);
        let e = engine(&t, true);
        for action in [Action::Delete, Action::Trash] {
            let r = run(&e, action, &[target(&t, "item")]);
            assert_eq!(r[0].outcome, Outcome::DryRun);
        }
        assert!(t.path("item/a/b/c.txt").exists());
        assert!(!t.path("data/Trash").exists());
        let l = log_lines(&t);
        assert_eq!(l.len(), 4);
        assert!(l.iter().all(|l| l.contains(" DRY-RUN ")), "{l:?}");
    }

    #[test]
    fn protected_paths_are_refused_and_not_logged() {
        let t = TestDir::new();
        let e = engine(&t, false);
        fs::create_dir_all(t.path("mnt/disk")).unwrap();
        // Guard refusals: fake home, its parent, a mount point, system paths.
        // (Only the guard decides here; with a real path nothing is touched.)
        let mut targets = vec![target(&t, "home"), target(&t, "mnt")];
        for p in ["/etc", "/usr/bin", "/"] {
            targets.push(Target {
                path: PathBuf::from(p),
                size: 0,
                entries: 0,
                name: None,
                to_dir: None,
                ident: None,
                stamp: None,
                keep: Vec::new(),
            });
        }
        let r = run(&e, Action::Delete, &targets);
        for rep in &r {
            assert!(matches!(rep.outcome, Outcome::Refused(_)), "{rep:?}");
        }
        assert!(t.path("home").exists() && t.path("mnt/disk").exists());
        assert!(log_lines(&t).is_empty());
    }

    #[test]
    fn no_log_means_no_action_for_any_item() {
        let t = TestDir::new();
        sample(&t);
        let log = Log::open(Path::new("/dev/full"), false).unwrap();
        let guard = Guard::new(&t.path("home"), vec![]);
        let e = Engine::with(log, t.path("data"), guard);
        let r = run(
            &e,
            Action::Delete,
            &[target(&t, "item"), target(&t, "outside")],
        );
        assert!(matches!(r[0].outcome, Outcome::Failed(_)));
        assert!(matches!(r[1].outcome, Outcome::Skipped(_)));
        assert!(t.path("item/top.txt").exists() && t.path("outside/keep.txt").exists());
    }

    #[test]
    fn unreadable_subdir_is_reported_rest_is_deleted() {
        if rustix::process::geteuid().is_root() {
            return;
        }
        let t = TestDir::new();
        t.write("item/ok.txt", b"x");
        t.write("item/locked/secret", b"x");
        fs::set_permissions(t.path("item/locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let e = engine(&t, false);
        let r = run(&e, Action::Delete, &[target(&t, "item")]);
        let Outcome::Failed(msg) = &r[0].outcome else {
            panic!("{r:?}")
        };
        assert!(msg.contains("locked"), "{msg}");
        assert!(!t.path("item/ok.txt").exists(), "the rest was deleted");
        assert!(
            t.path("item").exists(),
            "item stays because locked/ remains"
        );
        assert!(log_lines(&t)[1].contains(" DELETE FAIL "));
    }

    #[test]
    fn cancel_stops_before_next_item() {
        let t = TestDir::new();
        sample(&t);
        let e = engine(&t, false);
        let cancel = AtomicBool::new(true);
        let r = e.run(
            Action::Delete,
            &[target(&t, "item")],
            &cancel,
            &Progress::default(),
        );
        assert!(matches!(r[0].outcome, Outcome::Skipped(_)));
        assert!(t.path("item/top.txt").exists());
        assert!(log_lines(&t).is_empty());
    }

    #[test]
    fn cancel_during_tree_leaves_partial_and_says_so() {
        let t = TestDir::new();
        for i in 0..50 {
            t.write(&format!("item/f{i}"), b"x");
        }
        let cancel = AtomicBool::new(true);
        let err = remove_tree(
            t.checked(&t.path("item")),
            51,
            &cancel,
            &Progress::default(),
        )
        .unwrap_err();
        assert_eq!(err, "stopped; 0 of 51 entries deleted");
        assert!(t.path("item").exists());
    }

    #[test]
    fn swapped_parent_symlink_is_not_followed() {
        // After the check, a parent directory replaced by a symlink makes
        // the strict open fail instead of deleting through the link.
        let t = TestDir::new();
        t.write("outside/victim.txt", b"v");
        symlink(t.path("outside"), t.path("parent")).unwrap();
        let err = remove_tree(
            t.checked(&t.path("parent/victim.txt")),
            1,
            &AtomicBool::new(false),
            &Progress::default(),
        )
        .unwrap_err();
        assert!(err.contains("cannot open folder"), "{err}");
        assert!(t.path("outside/victim.txt").exists());
    }
}
