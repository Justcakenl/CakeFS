//! Duplicate files in Storage (`F`): files below the folder shown with
//! exactly the same content. Read-only: contents are only hashed, never
//! shown or run; removing a copy goes through the trash confirmation.
//!
//! The candidates come from the finished scan (no new walk): regular
//! files that are not a second hard link, not unreadable, not deleted.
//! Then, on a background thread with its own small pool:
//! 1. sizes: `statx` per file (from its folder, never through a link) for
//!    the exact size and (device, inode); a second link to one inode is
//!    never a duplicate, empty files are left out;
//! 2. same size: SHA-256 of the first 64 KiB;
//! 3. same start and over 64 KiB: SHA-256 of the whole file, read in
//!    1 MiB pieces.
//!
//! A file is opened from its folder with `O_NOFOLLOW | O_NONBLOCK`; it must
//! still be the same regular file (device, inode, size, time) before and
//! after reading, else it counts as changed and is left out. Nothing is
//! read into memory whole; per file only its path, stamp and hashes.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, statx};
use rustix::io::Errno;

use crate::core::delete::{STAMP_MASK, Stamp};
use crate::core::fsops::{self, NOFOLLOW};
use crate::core::sha256::Sha256;
use crate::storage::tree::{Kind, Tree, flag};

/// Bytes hashed first; larger files with the same start are read whole.
pub const HEAD: u64 = 64 * 1024;
const CHUNK: usize = 1024 * 1024;
const OPEN_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);
/// Nodes read from the tree per lock (the screen draws in between).
const NODES_PER_LOCK: usize = 50_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// The tree node (for showing it and for the trash job).
    pub node: u32,
    pub path: PathBuf,
    pub stamp: Stamp,
}

/// The copies of a group that stay, as they were compared.
pub type Keep = Vec<(PathBuf, Stamp)>;
/// A marked file and the copies of its group that stay.
pub type Marked = (File, Keep);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub size: u64,
    /// Sorted by path.
    pub files: Vec<File>,
}

impl Group {
    /// Space the extra copies take.
    pub fn extra(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

/// Where a running comparison is; readable while it runs.
#[derive(Debug, Default)]
pub struct Counts {
    /// 0 listing, 1 sizes, 2 contents.
    pub stage: AtomicU8,
    /// Files listed (stage 0) / looked at (stage 1).
    pub files: AtomicU64,
    /// Files to read in stage 2, and read so far.
    pub to_read: AtomicU64,
    pub read: AtomicU64,
    pub bytes_total: AtomicU64,
    pub bytes_read: AtomicU64,
    pub unreadable: AtomicU64,
    pub changed: AtomicU64,
}

/// One line of the list: a group's head, or one of its files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Head(usize),
    File(usize, usize),
}

pub struct Dupes {
    /// The folder compared.
    pub base: PathBuf,
    pub groups: Vec<Group>,
    pub rows: Vec<Row>,
    /// Cursor row (always a file row once there are groups).
    pub selected: usize,
    /// Marked files (tree nodes).
    pub marks: HashSet<u32>,
    /// One line for the user (a refusal, a copied path).
    pub note: Option<String>,
    pub counts: Arc<Counts>,
    pub took: Option<Duration>,
    cancel: Arc<AtomicBool>,
    job: Option<JoinHandle<Vec<Group>>>,
    started: Instant,
}

impl Dupes {
    /// Compare the files below `dir` of the finished scan `tree`.
    pub fn start(tree: Arc<Mutex<Tree>>, dir: u32) -> Dupes {
        let base = {
            let t = tree.lock().unwrap_or_else(PoisonError::into_inner);
            PathBuf::from(OsStr::from_bytes(&t.path(dir)))
        };
        let counts = Arc::new(Counts::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let (c, stop) = (Arc::clone(&counts), Arc::clone(&cancel));
        let job = std::thread::Builder::new()
            .name("duplicates".to_owned())
            .spawn(move || compare(&tree, dir, &c, &stop))
            .ok();
        if job.is_none() {
            counts.unreadable.fetch_add(1, Relaxed);
        }
        Dupes {
            base,
            groups: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            marks: HashSet::new(),
            note: None,
            counts,
            took: job.is_none().then_some(Duration::ZERO),
            cancel,
            job,
            started: Instant::now(),
        }
    }

    pub fn running(&self) -> bool {
        self.job.is_some()
    }

    /// Take the result once the comparison is done. True while it runs
    /// (the counters change) or when it just finished.
    pub fn poll(&mut self) -> bool {
        let Some(job) = &self.job else {
            return false;
        };
        if !job.is_finished() {
            return true;
        }
        let groups = self.job.take().map(JoinHandle::join);
        self.groups = match groups {
            Some(Ok(g)) => g,
            _ => Vec::new(),
        };
        self.took = Some(self.started.elapsed());
        self.rebuild();
        true
    }

    fn rebuild(&mut self) {
        self.rows.clear();
        for (g, group) in self.groups.iter().enumerate() {
            self.rows.push(Row::Head(g));
            self.rows
                .extend((0..group.files.len()).map(|i| Row::File(g, i)));
        }
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        if matches!(self.rows.get(self.selected), Some(Row::Head(_))) {
            self.selected += 1;
        }
    }

    /// The file under the cursor.
    pub fn selected_file(&self) -> Option<&File> {
        match self.rows.get(self.selected)? {
            Row::File(g, i) => self.groups.get(*g)?.files.get(*i),
            Row::Head(_) => None,
        }
    }

    /// Move the cursor by `delta` file rows (heads are skipped).
    pub fn move_by(&mut self, delta: isize) -> bool {
        let files: Vec<usize> = (0..self.rows.len())
            .filter(|&i| matches!(self.rows[i], Row::File(..)))
            .collect();
        let Some(at) = files.iter().position(|&i| i >= self.selected) else {
            return false;
        };
        let to = at.saturating_add_signed(delta).min(files.len() - 1);
        let before = self.selected;
        self.selected = files[to];
        self.selected != before
    }

    pub fn toggle_mark(&mut self) -> bool {
        let Some(node) = self.selected_file().map(|f| f.node) else {
            return false;
        };
        if !self.marks.remove(&node) {
            self.marks.insert(node);
        }
        true
    }

    /// Marked files and the space they take.
    pub fn marked(&self) -> (usize, u64) {
        self.groups
            .iter()
            .flat_map(|g| g.files.iter().map(move |f| (g.size, f)))
            .filter(|(_, f)| self.marks.contains(&f.node))
            .fold((0, 0), |(n, b), (size, _)| (n + 1, b + size))
    }

    /// The marked files to move to the trash, each with the copies that
    /// stay in its group (checked again right before acting), and all
    /// copies that stay. Refused when every file of a group is marked: at
    /// least one copy always stays.
    pub fn to_trash(&self) -> Result<(Vec<Marked>, Vec<PathBuf>), String> {
        if self.marks.is_empty() {
            return Err("Mark the copies to remove with Space first.".to_owned());
        }
        let (mut go, mut stay) = (Vec::new(), Vec::new());
        for g in &self.groups {
            let (marked, kept): (Vec<&File>, Vec<&File>) =
                g.files.iter().partition(|f| self.marks.contains(&f.node));
            if marked.is_empty() {
                continue;
            }
            if kept.is_empty() {
                return Err(format!(
                    "Keep at least one copy: every file of a group is marked ({}).",
                    crate::ui::display_name(g.files[0].path.as_os_str().as_bytes())
                ));
            }
            let keep: Keep = kept.iter().map(|f| (f.path.clone(), f.stamp)).collect();
            go.extend(marked.into_iter().map(|f| (f.clone(), keep.clone())));
            stay.extend(kept.into_iter().map(|f| f.path.clone()));
        }
        Ok((go, stay))
    }

    /// Drop files whose node is gone from the tree (moved to the trash),
    /// and groups that have no duplicates left.
    pub fn prune(&mut self, tree: &Tree) {
        let gone = |f: &File| tree.node(f.node).flags & flag::DELETED != 0;
        for g in &mut self.groups {
            g.files.retain(|f| !gone(f));
        }
        self.groups.retain(|g| g.files.len() > 1);
        let live: HashSet<u32> = self
            .groups
            .iter()
            .flat_map(|g| g.files.iter().map(|f| f.node))
            .collect();
        self.marks.retain(|n| live.contains(n));
        self.rebuild();
    }

    pub fn elapsed(&self) -> Duration {
        self.took.unwrap_or_else(|| self.started.elapsed())
    }
}

impl Drop for Dupes {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

/// The whole comparison (runs on its own thread).
fn compare(tree: &Mutex<Tree>, dir: u32, counts: &Counts, cancel: &AtomicBool) -> Vec<Group> {
    let folders = list(tree, dir, counts, cancel);
    let Ok(pool) = crate::files::search::background_pool("duplicates") else {
        counts.unreadable.fetch_add(1, Relaxed);
        return Vec::new();
    };
    pool.install(|| {
        counts.stage.store(1, Relaxed);
        counts.files.store(0, Relaxed);
        let files: Vec<File> = folders
            .par_iter()
            .flat_map_iter(|f| sizes(f, counts, cancel))
            .collect();
        let groups = same_size(files);
        counts.stage.store(2, Relaxed);
        let heads: u64 = groups
            .iter()
            .flatten()
            .map(|f| f.stamp.size.min(HEAD))
            .sum();
        let whole: u64 = groups
            .iter()
            .filter(|g| g[0].stamp.size > HEAD)
            .flatten()
            .map(|f| f.stamp.size)
            .sum();
        counts.bytes_total.store(heads + whole, Relaxed);
        counts
            .to_read
            .store(groups.iter().map(|g| g.len() as u64).sum(), Relaxed);
        let groups = split(groups, HEAD, counts, cancel);
        let groups = split(groups, u64::MAX, counts, cancel);
        if cancel.load(Relaxed) {
            return Vec::new();
        }
        let mut out: Vec<Group> = groups
            .into_iter()
            .map(|mut files| {
                files.sort_by(|a, b| a.path.cmp(&b.path));
                Group {
                    size: files[0].stamp.size,
                    files,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            b.extra()
                .cmp(&a.extra())
                .then(b.size.cmp(&a.size))
                .then(a.files[0].path.cmp(&b.files[0].path))
        });
        out
    })
}

/// A folder with the candidate files in it.
struct Folder {
    path: PathBuf,
    files: Vec<(u32, Box<[u8]>)>,
}

/// The candidates below `dir`, per folder; the tree is locked in short
/// pieces.
fn list(tree: &Mutex<Tree>, dir: u32, counts: &Counts, cancel: &AtomicBool) -> Vec<Folder> {
    let skip = flag::HARDLINK_DUP | flag::ERROR | flag::DELETED | flag::OTHER_FS;
    let mut stack = vec![dir];
    let mut out = Vec::new();
    while !stack.is_empty() && !cancel.load(Relaxed) {
        let t = tree.lock().unwrap_or_else(PoisonError::into_inner);
        let mut budget = NODES_PER_LOCK;
        while budget > 0
            && let Some(d) = stack.pop()
        {
            let mut files = Vec::new();
            for c in t.children(d) {
                budget = budget.saturating_sub(1);
                let n = t.node(c);
                if n.flags & skip != 0 {
                    continue;
                }
                match n.kind {
                    Kind::Dir => stack.push(c),
                    Kind::File => files.push((c, t.name(c).into())),
                    Kind::Symlink | Kind::Other => {}
                }
            }
            if !files.is_empty() {
                counts.files.fetch_add(files.len() as u64, Relaxed);
                out.push(Folder {
                    path: PathBuf::from(OsStr::from_bytes(&t.path(d))),
                    files,
                });
            }
        }
    }
    out
}

/// Stage 1: the exact size and stamp of each candidate in one folder.
fn sizes(f: &Folder, counts: &Counts, cancel: &AtomicBool) -> Vec<File> {
    if cancel.load(Relaxed) {
        return Vec::new();
    }
    let Ok(fd) = fsops::open_dir_strict(&f.path) else {
        counts.unreadable.fetch_add(f.files.len() as u64, Relaxed);
        return Vec::new();
    };
    let mut out = Vec::new();
    for (node, name) in &f.files {
        counts.files.fetch_add(1, Relaxed);
        let st = match statx(&fd, OsStr::from_bytes(name), NOFOLLOW, STAMP_MASK) {
            Ok(st) => st,
            Err(Errno::NOENT) => continue,
            Err(_) => {
                counts.unreadable.fetch_add(1, Relaxed);
                continue;
            }
        };
        let regular = FileType::from_raw_mode(st.stx_mode.into()) == FileType::RegularFile;
        match Stamp::of(&st) {
            Some(stamp) if regular && stamp.size > 0 => out.push(File {
                node: *node,
                path: f.path.join(OsStr::from_bytes(name)),
                stamp,
            }),
            _ => {}
        }
    }
    out
}

/// Groups of two or more files with one size; one file per inode.
fn same_size(files: Vec<File>) -> Vec<Vec<File>> {
    let mut seen = HashSet::new();
    let mut by_size: HashMap<u64, Vec<File>> = HashMap::new();
    let mut files = files;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    for f in files {
        if seen.insert((f.stamp.dev, f.stamp.ino)) {
            by_size.entry(f.stamp.size).or_default().push(f);
        }
    }
    by_size.into_values().filter(|g| g.len() > 1).collect()
}

/// Stages 2 and 3: split each group by the hash of its first `limit`
/// bytes (files no larger than `HEAD` were read whole in stage 2 and
/// are not read again). Files that changed or cannot be read drop out.
fn split(
    groups: Vec<Vec<File>>,
    limit: u64,
    counts: &Counts,
    cancel: &AtomicBool,
) -> Vec<Vec<File>> {
    let (todo, done): (Vec<_>, Vec<_>) = groups
        .into_iter()
        .partition(|g| limit == HEAD || g[0].stamp.size > HEAD);
    let hashed: Vec<(usize, File, [u8; 32])> = todo
        .into_par_iter()
        .enumerate()
        .flat_map_iter(|(g, files)| {
            files.into_iter().filter_map(move |f| {
                let len = f.stamp.size.min(limit);
                let h = hash(&f, len, counts, cancel);
                if limit == HEAD {
                    counts.read.fetch_add(1, Relaxed);
                }
                Some((g, f, h?))
            })
        })
        .collect();
    let mut by_hash: HashMap<(usize, [u8; 32]), Vec<File>> = HashMap::new();
    for (g, f, h) in hashed {
        by_hash.entry((g, h)).or_default().push(f);
    }
    let mut out = done;
    out.extend(by_hash.into_values().filter(|g| g.len() > 1));
    out
}

/// SHA-256 of the first `len` bytes of `f`; `None` when it changed,
/// cannot be read, or the comparison was cancelled.
fn hash(f: &File, len: u64, counts: &Counts, cancel: &AtomicBool) -> Option<[u8; 32]> {
    if cancel.load(Relaxed) {
        return None;
    }
    match read_hash(f, len, counts, cancel) {
        Ok(h) => Some(h),
        Err(Why::Changed) => {
            counts.changed.fetch_add(1, Relaxed);
            None
        }
        Err(Why::Unreadable) => {
            counts.unreadable.fetch_add(1, Relaxed);
            None
        }
        Err(Why::Cancelled) => None,
    }
}

enum Why {
    Changed,
    Unreadable,
    Cancelled,
}

fn read_hash(f: &File, len: u64, counts: &Counts, cancel: &AtomicBool) -> Result<[u8; 32], Why> {
    let (parent, name) = fsops::split(&f.path).map_err(|_| Why::Unreadable)?;
    let dir = fsops::open_dir_strict(parent).map_err(|_| Why::Unreadable)?;
    let fd = match openat(&dir, name, OPEN_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        // Now a link, or gone: not the file that was looked at.
        Err(Errno::LOOP | Errno::NOENT) => return Err(Why::Changed),
        Err(_) => return Err(Why::Unreadable),
    };
    let same = |fd: &rustix::fd::OwnedFd| {
        statx(fd, c"", AtFlags::EMPTY_PATH, STAMP_MASK)
            .ok()
            .and_then(|st| Stamp::of(&st))
            == Some(f.stamp)
    };
    if !same(&fd) {
        return Err(Why::Changed);
    }
    let mut file = std::fs::File::from(fd);
    let mut sha = Sha256::new();
    let mut buf = vec![0u8; CHUNK.min(len as usize)];
    let mut left = len;
    while left > 0 {
        if cancel.load(Relaxed) {
            return Err(Why::Cancelled);
        }
        let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        match file.read(&mut buf[..want]) {
            // Shorter than its size: it shrank.
            Ok(0) => return Err(Why::Changed),
            Ok(n) => {
                sha.update(&buf[..n]);
                left -= n as u64;
                counts.bytes_read.fetch_add(n as u64, Relaxed);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err(Why::Unreadable),
        }
    }
    let fd = rustix::fd::OwnedFd::from(file);
    if !same(&fd) {
        return Err(Why::Changed);
    }
    Ok(sha.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::scan::{self, Options, Progress};
    use crate::storage::tree::ROOT;
    use crate::testdir::TestDir;

    fn tree_of(t: &TestDir) -> Arc<Mutex<Tree>> {
        let opts = Options::default();
        let root = scan::open_root(&t.path(""), &opts).unwrap();
        Arc::new(Mutex::new(scan::scan(root, &opts, &Progress::default())))
    }

    fn finish(d: &mut Dupes) {
        let end = Instant::now() + Duration::from_secs(30);
        while d.running() && Instant::now() < end {
            d.poll();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!d.running(), "comparison did not finish");
    }

    fn rel(t: &TestDir, d: &Dupes) -> Vec<Vec<String>> {
        let base = t.path("");
        let base = std::fs::canonicalize(&base).unwrap();
        d.groups
            .iter()
            .map(|g| {
                g.files
                    .iter()
                    .map(|f| {
                        f.path
                            .strip_prefix(&base)
                            .unwrap()
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn only_byte_for_byte_copies_count_and_hard_links_do_not() {
        let t = TestDir::new();
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let mut big_last = big.clone();
        *big_last.last_mut().unwrap() ^= 1;
        let mut big_first = big.clone();
        big_first[0] ^= 1;
        t.write("a/big.bin", &big);
        t.write("b/big copy.bin", &big);
        t.write("c/big.bin", &big);
        t.write("near/last.bin", &big_last); // same start, other end
        t.write("near/first.bin", &big_first); // same size, other start
        t.write("s/one.txt", b"hello");
        t.write("s/two.txt", b"hello");
        t.write("s/other.txt", b"hellO");
        t.write("e/empty1", b"");
        t.write("e/empty2", b"");
        std::fs::hard_link(t.path("s/one.txt"), t.path("s/link.txt")).unwrap();
        std::os::unix::fs::symlink(t.path("s/one.txt"), t.path("s/sym.txt")).unwrap();
        rustix::fs::mknodat(
            rustix::fs::CWD,
            t.path("s/fifo.txt"),
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        let mut d = Dupes::start(tree_of(&t), ROOT);
        finish(&mut d);
        let groups = rel(&t, &d);
        assert_eq!(groups.len(), 2, "{groups:?}");
        assert_eq!(groups[0], ["a/big.bin", "b/big copy.bin", "c/big.bin"]);
        // One of the two names of the hard-linked inode, never both.
        assert_eq!(groups[1].len(), 2, "{groups:?}");
        assert!(groups[1].contains(&"s/two.txt".to_owned()));
        assert_eq!(d.groups[0].extra(), 400_000);
        let c = &d.counts;
        assert_eq!(
            (c.unreadable.load(Relaxed), c.changed.load(Relaxed)),
            (0, 0)
        );
        // The cursor starts on the first file, not on a head.
        assert_eq!(d.rows[d.selected], Row::File(0, 0));
        assert!(d.move_by(3) && d.rows[d.selected] == Row::File(1, 0));
    }

    #[test]
    fn at_least_one_copy_stays_and_trashed_copies_leave_the_list() {
        let t = TestDir::new();
        for name in ["x/1.txt", "x/2.txt", "x/3.txt"] {
            t.write(name, b"same");
        }
        let tree = tree_of(&t);
        let mut d = Dupes::start(Arc::clone(&tree), ROOT);
        finish(&mut d);
        assert!(d.to_trash().unwrap_err().starts_with("Mark the copies"));
        for _ in 0..3 {
            d.toggle_mark();
            d.move_by(1);
        }
        assert!(
            d.to_trash()
                .unwrap_err()
                .starts_with("Keep at least one copy")
        );
        d.toggle_mark(); // the last one again: unmarked
        let (go, stay) = d.to_trash().unwrap();
        assert_eq!(go.len(), 2);
        assert_eq!(stay.len(), 1);
        assert!(stay[0].ends_with("x/3.txt"));
        assert!(
            go.iter()
                .all(|(_, keep)| keep.len() == 1 && keep[0].0 == stay[0])
        );
        assert_eq!(d.marked(), (2, 8));
        // The trash job removed one of them from the tree.
        tree.lock().unwrap().remove(go[0].0.node);
        d.prune(&tree.lock().unwrap());
        assert_eq!(d.groups[0].files.len(), 2);
        assert_eq!(d.marks.len(), 1);
        tree.lock().unwrap().remove(go[1].0.node);
        d.prune(&tree.lock().unwrap());
        assert!(d.groups.is_empty() && d.rows.is_empty() && d.marks.is_empty());
    }

    #[test]
    fn a_file_that_changes_or_becomes_a_link_is_not_read() {
        let t = TestDir::new();
        t.write("f.txt", b"0123456789");
        let path = t.path("f.txt");
        let stamp = Stamp::now(&path).unwrap();
        let f = File {
            node: 0,
            path: path.clone(),
            stamp,
        };
        let (counts, stop) = (Counts::default(), AtomicBool::new(false));
        assert!(hash(&f, 10, &counts, &stop).is_some());
        // Grown: other size.
        t.write("f.txt", b"0123456789+");
        assert!(hash(&f, 10, &counts, &stop).is_none());
        // A link in its place.
        std::fs::remove_file(&path).unwrap();
        t.write("g.txt", b"0123456789");
        std::os::unix::fs::symlink(t.path("g.txt"), &path).unwrap();
        assert!(hash(&f, 10, &counts, &stop).is_none());
        assert_eq!(counts.changed.load(Relaxed), 2);
        // Cancelled: nothing read, nothing counted.
        let g = File {
            path: t.path("g.txt"),
            stamp: Stamp::now(&t.path("g.txt")).unwrap(),
            node: 0,
        };
        stop.store(true, Relaxed);
        assert!(hash(&g, 10, &counts, &stop).is_none());
        assert_eq!(counts.changed.load(Relaxed), 2);
    }

    #[test]
    fn unreadable_files_are_counted_and_only_the_folder_shown_is_compared() {
        use std::os::unix::fs::PermissionsExt;
        let t = TestDir::new();
        t.write("in/a.txt", b"dup");
        t.write("in/b.txt", b"dup");
        t.write("in/locked.txt", b"dup");
        t.write("out/c.txt", b"dup");
        std::fs::set_permissions(
            t.path("in/locked.txt"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        let tree = tree_of(&t);
        let dir = {
            let t2 = tree.lock().unwrap();
            t2.children(ROOT).find(|&c| t2.name(c) == b"in").unwrap()
        };
        let mut d = Dupes::start(tree, dir);
        finish(&mut d);
        std::fs::set_permissions(
            t.path("in/locked.txt"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let groups = rel(&t, &d);
        if rustix::process::geteuid().is_root() {
            assert_eq!(groups[0].len(), 3);
        } else {
            assert_eq!(groups, [["in/a.txt", "in/b.txt"]]);
            assert_eq!(d.counts.unreadable.load(Relaxed), 1);
        }
    }
}
