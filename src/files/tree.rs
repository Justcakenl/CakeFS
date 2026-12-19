//! The Files list as a flat list of rows: a folder's entries, with opened
//! subfolders shown inline below their row (a tree). Opening a folder
//! inserts its rows, closing removes them. Size, date and item count are
//! read per row only when it is shown (or sorted on). Sorting a big list
//! runs on a background thread so keys never wait for it.

use std::cmp::Ordering;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::JoinHandle;

use rustix::fs::{StatxFlags, statx};

use crate::core::fsops::{self, NOFOLLOW};
use crate::files::dir::{self, Entry, Kind};

/// Folders with more entries than this show "N+ items".
pub const COUNT_LIMIT: u64 = 100_000;
/// Re-sorting more rows than this runs in the background.
const SORT_IN_BACKGROUND: usize = 10_000;
/// Sorting on size or date needs a `statx` per row: more unread rows than
/// this also run in the background.
const STAT_IN_BACKGROUND: usize = 2_000;
/// Rows handed to a background sort per frame (copying them all at once
/// would hold up a key in a huge folder).
const PREPARE_PER_FRAME: usize = 16_384;

/// What the list is sorted on (always by name within equal values).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    Name,
    Size,
    Date,
}

impl Order {
    pub fn next(self) -> Order {
        match self {
            Order::Name => Order::Size,
            Order::Size => Order::Date,
            Order::Date => Order::Name,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Order::Name => "name",
            Order::Size => "size",
            Order::Date => "date",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sorting {
    pub order: Order,
    pub reverse: bool,
    pub dirs_first: bool,
}

impl Sorting {
    /// The same sorting in the other direction.
    fn flipped(self) -> Sorting {
        Sorting {
            reverse: !self.reverse,
            ..self
        }
    }
}

/// Details of one entry, read with one `statx` (no symlink followed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    /// `false`: the entry could not be read (gone, no access).
    pub ok: bool,
    pub size: u64,
    /// Modification time, seconds since 1970.
    pub mtime: i64,
    /// Folders: number of entries (at most [`COUNT_LIMIT`]); `None` until
    /// counted or when the folder cannot be read.
    pub items: Option<u64>,
    /// Any execute bit is set (for the file's icon).
    pub exec: bool,
}

#[derive(Debug)]
pub struct Row {
    pub entry: Entry,
    /// 0 = entry of the root folder, 1 = inside an opened subfolder, ...
    pub depth: u16,
    /// Opened folder row: index in [`Listing::folders`] of its entries.
    pub open: Option<u32>,
    /// Index in [`Listing::folders`] of the folder that holds this entry.
    pub folder: u32,
    /// Read on demand, see [`Listing::stat`] and [`Listing::count`].
    pub meta: Option<Meta>,
    /// The item count was tried (also when it failed).
    pub counted: bool,
    /// Marked with Space for an action.
    pub marked: bool,
}

/// One listed folder (root or opened subfolder). The descriptor is closed
/// when the folder is closed, so opening many folders uses no descriptors.
#[derive(Debug)]
pub struct Folder {
    pub path: PathBuf,
    pub fd: Option<OwnedFd>,
}

#[derive(Debug)]
pub struct Listing {
    /// `folders[0]` is the root. Slots of closed folders are reused, so
    /// this never holds more slots than folders open at the same time.
    pub folders: Vec<Folder>,
    /// Slots in `folders` of closed folders (path and descriptor dropped).
    free: Vec<u32>,
    pub rows: Vec<Row>,
    /// The sorting asked for (shown on screen).
    pub sorting: Sorting,
    /// The order `rows` are in; `None`: not sorted as a whole yet.
    applied: Option<Sorting>,
    /// A background sort towards `sorting`.
    job: Option<SortJob>,
}

impl Listing {
    /// Read the folder at the absolute `path` (no symlink anywhere in it).
    /// A big folder shows by name at once and sorts on size or date in the
    /// background.
    pub fn open(path: &Path, sorting: Sorting) -> io::Result<Listing> {
        let fd = fsops::open_dir_strict(path)?;
        let entries = dir::read(&fd)?;
        let n = entries.len();
        let mut l = Listing {
            folders: vec![Folder {
                path: path.to_owned(),
                fd: Some(fd),
            }],
            free: Vec::new(),
            rows: rows(entries, 0, 0),
            sorting,
            applied: None,
            job: None,
        };
        l.insert_sorted(0, n);
        l.settle();
        Ok(l)
    }

    /// Full path of row `i`.
    pub fn path(&self, i: usize) -> PathBuf {
        let r = &self.rows[i];
        self.folders[r.folder as usize]
            .path
            .join(std::ffi::OsStr::from_bytes(&r.entry.name))
    }

    /// Show the entries of folder row `i` below it. Symlinks are never
    /// opened (not even to a folder). Returns false if `i` is not a closed
    /// folder.
    pub fn expand(&mut self, i: usize) -> io::Result<bool> {
        let r = &self.rows[i];
        if r.entry.kind != Kind::Dir || r.open.is_some() {
            return Ok(false);
        }
        let parent = self.folders[r.folder as usize].fd.as_ref();
        let parent = parent.ok_or_else(|| io::Error::other("folder is closed"))?;
        let fd = dir::open_child(parent, &r.entry.name)?;
        let entries = dir::read(&fd)?;
        let path = self.path(i);
        let depth = r.depth + 1;
        let n = entries.len();
        let slot = Folder { path, fd: Some(fd) };
        let folder = match self.free.pop() {
            Some(f) => {
                self.folders[f as usize] = slot;
                f
            }
            None => {
                self.folders.push(slot);
                (self.folders.len() - 1) as u32
            }
        };
        self.rows[i].open = Some(folder);
        self.rows.splice(i + 1..i + 1, rows(entries, depth, folder));
        self.insert_sorted(i + 1, n);
        self.settle();
        Ok(true)
    }

    /// Hide everything below folder row `i`. Returns false if it was not open.
    pub fn collapse(&mut self, i: usize) -> bool {
        let Some(own) = self.rows[i].open.take() else {
            return false;
        };
        let end = self.subtree_end(i);
        let nested: Vec<u32> = self.rows.drain(i + 1..end).filter_map(|r| r.open).collect();
        for f in nested.into_iter().chain([own]) {
            self.folders[f as usize] = Folder {
                path: PathBuf::new(),
                fd: None,
            };
            self.free.push(f);
        }
        // The rows changed: a running sort starts again on the new rows.
        self.settle();
        true
    }

    /// Take the entries at `gone` (deleted or moved away) out of the list,
    /// with everything shown inside them; no folder is read again. Folders
    /// that held them count their items again when next shown. Returns the
    /// number of rows taken out.
    pub fn remove(&mut self, gone: &std::collections::HashSet<PathBuf>) -> usize {
        if gone.is_empty() {
            return 0;
        }
        let mut keep = vec![true; self.rows.len()];
        let mut recount = Vec::new();
        let mut i = 0;
        while i < self.rows.len() {
            if !gone.contains(&self.path(i)) {
                i += 1;
                continue;
            }
            let end = self.subtree_end(i);
            keep[i..end].fill(false);
            for r in &mut self.rows[i..end] {
                if let Some(f) = r.open.take() {
                    self.folders[f as usize] = Folder {
                        path: PathBuf::new(),
                        fd: None,
                    };
                    self.free.push(f);
                }
            }
            recount.extend(self.parent(i));
            i = end;
        }
        for p in recount {
            let r = &mut self.rows[p];
            r.counted = false;
            r.meta = None;
        }
        let before = self.rows.len();
        let mut flags = keep.into_iter();
        self.rows.retain(|_| flags.next().unwrap_or(true));
        // A running sort worked on the old rows: start it again.
        if self.job.is_some() {
            self.settle();
        }
        before - self.rows.len()
    }

    /// The entry `old` of folder slot `folder` was renamed to `new`: rename
    /// its row (and the paths of folders open inside it) and move it to
    /// its sorted place. Returns its new index.
    pub fn renamed(&mut self, folder: u32, old: &[u8], new: &[u8]) -> Option<usize> {
        let i = self
            .rows
            .iter()
            .position(|r| r.folder == folder && &*r.entry.name == old)?;
        self.rows[i].entry.name = Arc::from(new);
        // Folders open inside it: their paths start with the old path.
        let end = self.subtree_end(i);
        for j in i..end {
            if let Some(f) = self.rows[j].open {
                self.folders[f as usize].path = self.path(j);
            }
        }
        Some(self.place(i))
    }

    /// The slot of the shown folder at `dir`, if it is shown.
    pub fn slot_of(&self, dir: &Path) -> Option<u32> {
        (0..self.folders.len())
            .find(|&i| !self.free.contains(&(i as u32)) && self.folders[i].path == dir)
            .map(|i| i as u32)
    }

    /// The row of the (closed) folder at `dir` counts its items again when
    /// next drawn. `false` if it is not in the list.
    pub fn recount(&mut self, dir: &Path) -> bool {
        let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
            return false;
        };
        let Some(slot) = self.slot_of(parent) else {
            return false;
        };
        let name = name.as_bytes();
        match self
            .rows
            .iter_mut()
            .find(|r| r.folder == slot && &*r.entry.name == name)
        {
            Some(r) => {
                r.counted = false;
                r.meta = None;
                true
            }
            None => false,
        }
    }

    /// A new entry `name` exists in folder slot `folder`: add its row at its
    /// sorted place. Returns its index (`None` if that folder is not shown).
    pub fn added(&mut self, folder: u32, name: &[u8], kind: Kind) -> Option<usize> {
        let (at, depth) = if folder == 0 {
            (self.rows.len(), 0)
        } else {
            let head = self.rows.iter().position(|r| r.open == Some(folder))?;
            // One more item: it counts again when next shown.
            self.rows[head].counted = false;
            self.rows[head].meta = None;
            (self.subtree_end(head), self.rows[head].depth + 1)
        };
        let entry = Entry {
            name: Arc::from(name),
            kind,
        };
        self.rows
            .insert(at, rows(vec![entry], depth, folder).remove(0));
        Some(self.place(at))
    }

    /// Move row `i` (with the rows shown inside it) among the entries of
    /// its folder to where the sorting puts it. Returns its new index.
    fn place(&mut self, i: usize) -> usize {
        let s = self.applied.unwrap_or(self.sorting);
        if s.order != Order::Name {
            self.stat(i);
        }
        let parent = self.parent(i);
        let end = self.subtree_end(i);
        let block: Vec<Row> = self.rows.drain(i..end).collect();
        let depth = block[0].depth;
        let (lo, hi) = match parent {
            Some(p) => (p + 1, self.subtree_end(p)),
            None => (0, self.rows.len()),
        };
        let key = |r: &Row| {
            let m = r.meta.unwrap_or_default();
            (r.entry.kind, r.entry.name.clone(), m.size, m.mtime)
        };
        let (kind, name, size, mtime) = key(&block[0]);
        let at = (lo..hi)
            .find(|&j| {
                let r = &self.rows[j];
                if r.depth != depth {
                    return false;
                }
                let (k, n, sz, mt) = key(r);
                compare((kind, &name, size, mtime), (k, &n, sz, mt), s) == Ordering::Less
            })
            .unwrap_or(hi);
        self.rows.splice(at..at, block);
        // The rows changed: a running background sort starts again.
        if self.job.is_some() {
            self.settle();
        }
        at
    }

    /// First row after the rows shown inside row `i`.
    pub fn subtree_end(&self, i: usize) -> usize {
        let depth = self.rows[i].depth;
        self.rows[i + 1..]
            .iter()
            .position(|r| r.depth <= depth)
            .map_or(self.rows.len(), |p| i + 1 + p)
    }

    /// The opened folder row that contains row `i` (None at depth 0).
    pub fn parent(&self, i: usize) -> Option<usize> {
        let depth = self.rows[i].depth.checked_sub(1)?;
        self.rows[..i].iter().rposition(|r| r.depth == depth)
    }

    /// Read size and date of row `i` once (one `statx`, no follow).
    pub fn stat(&mut self, i: usize) -> Meta {
        let r = &self.rows[i];
        let meta = match r.meta {
            Some(m) => m,
            None => stat_in(self.folders[r.folder as usize].fd.as_ref(), &r.entry.name),
        };
        self.rows[i].meta = Some(meta);
        meta
    }

    /// Count the entries of folder row `i` once (not for symlinks).
    pub fn count(&mut self, i: usize) {
        let mut meta = self.stat(i);
        let r = &mut self.rows[i];
        if r.counted || r.entry.kind != Kind::Dir {
            return;
        }
        r.counted = true;
        if let Some(fd) = self.folders[r.folder as usize].fd.as_ref() {
            meta.items = dir::count(fd, &r.entry.name, COUNT_LIMIT).ok();
        }
        r.meta = Some(meta);
    }

    /// Sort on `sorting` (every opened folder keeps its rows below it).
    /// Small lists are sorted at once; a big list keeps its order until the
    /// background sort is done (see [`Listing::poll_sort`]).
    pub fn resort(&mut self, sorting: Sorting) {
        self.sorting = sorting;
        self.settle();
    }

    /// A background sort is running.
    pub fn sorting_busy(&self) -> bool {
        self.job.is_some()
    }

    /// Take the result of a finished background sort. Returns true when
    /// the rows changed order.
    pub fn poll_sort(&mut self) -> bool {
        let Some(job) = self.job.as_mut() else {
            return false;
        };
        if job.handle.is_none() {
            job.prepare(&self.rows, &self.folders);
            return false;
        }
        if !job.finished() {
            return false;
        }
        let job = self.job.take().expect("checked above");
        let target = job.target;
        match job.join() {
            Some((perm, metas)) => {
                self.apply(&perm, metas);
                self.applied = Some(target);
                true
            }
            None => false,
        }
    }

    /// Bring `rows` into the order `sorting` (or start the background sort
    /// that does). Stops a running background sort first: it worked on rows
    /// that may have changed.
    fn settle(&mut self) {
        self.job = None;
        let target = self.sorting;
        match self.applied {
            Some(a) if a == target => return,
            Some(a) if a.flipped() == target => {
                // Names in a folder are unique: the other direction is the
                // same order reversed (in place, O(n), no sort).
                reverse_rows(&mut self.rows, 0, target.dirs_first);
                self.applied = Some(target);
                return;
            }
            _ => {}
        }
        let small = self.rows.len() <= SORT_IN_BACKGROUND
            && (target.order == Order::Name
                || self.rows.iter().filter(|r| r.meta.is_none()).count() <= STAT_IN_BACKGROUND);
        if small {
            let mut keys: Vec<Key> = self.rows.iter().map(Key::of).collect();
            let folders = &self.folders;
            let stat = |f: u32, name: &[u8]| stat_in(folders[f as usize].fd.as_ref(), name);
            let perm =
                order(&mut keys, target, &stat, &AtomicBool::new(false)).expect("never cancelled");
            let metas = keys.iter().map(Key::meta).collect();
            self.apply(&perm, metas);
            self.applied = Some(target);
            return;
        }
        // Big: the rows are handed over in parts over the next frames (see
        // `poll_sort`), then sorted on another thread.
        self.job = Some(SortJob {
            target,
            cancel: Arc::new(AtomicBool::new(false)),
            keys: Vec::with_capacity(self.rows.len()),
            handle: None,
        });
    }

    /// Sort `n` freshly read rows from `start` (one folder's entries) like
    /// the rows around them (a new list: as asked). If that would be slow
    /// (a big folder on size or date), they are sorted by name now and the
    /// whole list later in the background (see [`Listing::settle`]).
    fn insert_sorted(&mut self, start: usize, n: usize) {
        let whole = start == 0 && self.rows.len() == n;
        let mut s = match self.applied {
            _ if whole => self.sorting,
            Some(a) => a,
            None => Sorting {
                order: Order::Name,
                ..self.sorting
            },
        };
        if s.order != Order::Name && n > STAT_IN_BACKGROUND {
            s.order = Order::Name;
        }
        if s.order != Order::Name {
            for i in start..start + n {
                self.stat(i);
            }
        }
        self.rows[start..start + n].sort_unstable_by(|a, b| {
            let (ma, mb) = (a.meta.unwrap_or_default(), b.meta.unwrap_or_default());
            compare(
                (a.entry.kind, &a.entry.name[..], ma.size, ma.mtime),
                (b.entry.kind, &b.entry.name[..], mb.size, mb.mtime),
                s,
            )
        });
        if whole {
            self.applied = Some(s);
        } else if self.applied != Some(s) {
            self.applied = None;
        }
    }

    /// Put the rows in the order `perm` (new position -> old index) and
    /// keep the details read meanwhile (`metas` by old index). In place:
    /// each cycle of the permutation is followed with swaps.
    fn apply(&mut self, perm: &[u32], metas: Vec<Option<Meta>>) {
        for (r, m) in self.rows.iter_mut().zip(metas) {
            if r.meta.is_none() {
                r.meta = m;
            }
        }
        let mut done = vec![false; perm.len()];
        for start in 0..perm.len() {
            // The row from `start` travels along its cycle until its place.
            let mut at = start;
            while !done[at] {
                done[at] = true;
                let from = perm[at] as usize;
                if from == start {
                    break;
                }
                self.rows.swap(at, from);
                at = from;
            }
        }
    }
}

/// A background sort: first the rows are copied as [`Key`]s a part per
/// frame, then a thread sorts them. Dropping it stops the thread at its
/// next check (its result is thrown away).
#[derive(Debug)]
struct SortJob {
    target: Sorting,
    cancel: Arc<AtomicBool>,
    /// Rows copied so far (moved to the thread when complete).
    keys: Vec<Key>,
    /// The sorting thread; `None` while copying. Taken by [`SortJob::join`].
    handle: Option<JoinHandle<Option<SortResult>>>,
}

/// New order (old row indices) and the details read for it.
type SortResult = (Vec<u32>, Vec<Option<Meta>>);

impl SortJob {
    /// Copy the next part of `rows`; when all are copied, start the thread
    /// with its own copies of the open folders' descriptors (closed when it
    /// ends) and of the keys (names shared).
    fn prepare(&mut self, rows: &[Row], folders: &[Folder]) {
        let from = self.keys.len();
        let to = (from + PREPARE_PER_FRAME).min(rows.len());
        self.keys.extend(rows[from..to].iter().map(Key::of));
        if to < rows.len() {
            return;
        }
        let fds: Vec<Option<OwnedFd>> = folders
            .iter()
            .map(|f| f.fd.as_ref().and_then(|fd| fd.try_clone().ok()))
            .collect();
        let mut keys = std::mem::take(&mut self.keys);
        let (target, stop) = (self.target, Arc::clone(&self.cancel));
        self.handle = Some(std::thread::spawn(move || {
            let stat = |f: u32, name: &[u8]| stat_in(fds[f as usize].as_ref(), name);
            let perm = order(&mut keys, target, &stat, &stop)?;
            Some((perm, keys.iter().map(Key::meta).collect()))
        }));
    }

    fn finished(&self) -> bool {
        self.handle.as_ref().is_some_and(JoinHandle::is_finished)
    }

    fn join(mut self) -> Option<SortResult> {
        self.handle.take()?.join().ok().flatten()
    }
}

impl Drop for SortJob {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

/// What sorting needs of one row; small and cheap to copy (the name is
/// shared). `read`: size and date are known (`ok` as in [`Meta`]).
#[derive(Debug)]
struct Key {
    name: Arc<[u8]>,
    size: u64,
    mtime: i64,
    folder: u32,
    depth: u16,
    kind: Kind,
    read: bool,
    ok: bool,
    exec: bool,
}

impl Key {
    fn of(r: &Row) -> Key {
        let m = r.meta.unwrap_or_default();
        Key {
            name: Arc::clone(&r.entry.name),
            size: m.size,
            mtime: m.mtime,
            folder: r.folder,
            depth: r.depth,
            kind: r.entry.kind,
            read: r.meta.is_some(),
            ok: m.ok,
            exec: m.exec,
        }
    }

    fn meta(&self) -> Option<Meta> {
        self.read.then_some(Meta {
            ok: self.ok,
            size: self.size,
            mtime: self.mtime,
            items: None,
            exec: self.exec,
        })
    }
}

/// The order of `keys` for `s` as old indices, each folder's rows staying
/// below it. Reads missing sizes and dates with `stat` first. `None` when
/// `cancel` was set.
fn order(
    keys: &mut [Key],
    s: Sorting,
    stat: &dyn Fn(u32, &[u8]) -> Meta,
    cancel: &AtomicBool,
) -> Option<Vec<u32>> {
    if s.order != Order::Name {
        for (i, k) in keys.iter_mut().enumerate() {
            if i % 1024 == 0 && cancel.load(Relaxed) {
                return None;
            }
            if !k.read {
                let m = stat(k.folder, &k.name);
                (k.size, k.mtime, k.ok, k.read) = (m.size, m.mtime, m.ok, true);
            }
        }
    }
    let mut out = Vec::with_capacity(keys.len());
    order_range(keys, 0, keys.len(), 0, s, &mut out);
    (!cancel.load(Relaxed)).then_some(out)
}

/// Order the entries at `depth` in `keys[start..end]`, each followed by the
/// rows inside it (ordered the same way).
fn order_range(keys: &[Key], start: usize, end: usize, depth: u16, s: Sorting, out: &mut Vec<u32>) {
    let mut blocks = Vec::new();
    let mut i = start;
    while i < end {
        let head = i;
        i += 1;
        while i < end && keys[i].depth > depth {
            i += 1;
        }
        blocks.push((head, i));
    }
    blocks.sort_unstable_by(|&(a, _), &(b, _)| {
        let (a, b) = (&keys[a], &keys[b]);
        compare(
            (a.kind, &a.name[..], a.size, a.mtime),
            (b.kind, &b.name[..], b.size, b.mtime),
            s,
        )
    });
    for (head, end) in blocks {
        out.push(head as u32);
        if end > head + 1 {
            order_range(keys, head + 1, end, depth + 1, s, out);
        }
    }
}

/// Size and date of `name` in the folder `fd` (no follow); an unreadable
/// entry (or a closed folder) gives `ok: false`.
fn stat_in(fd: Option<&OwnedFd>, name: &[u8]) -> Meta {
    let mask = StatxFlags::SIZE | StatxFlags::MTIME | StatxFlags::MODE;
    match fd.map(|fd| statx(fd, name, NOFOLLOW, mask)) {
        Some(Ok(st)) => Meta {
            ok: true,
            size: st.stx_size,
            mtime: st.stx_mtime.tv_sec,
            items: None,
            // Without MODE in the answer: not executable (fail closed).
            exec: st.stx_mask & StatxFlags::MODE.bits() != 0 && st.stx_mode & 0o111 != 0,
        },
        _ => Meta::default(),
    }
}

/// Order of two entries of the same folder: (kind, name, size, mtime);
/// unread sizes and dates count as 0.
fn compare(a: (Kind, &[u8], u64, i64), b: (Kind, &[u8], u64, i64), s: Sorting) -> Ordering {
    let dirs = if s.dirs_first {
        (b.0 == Kind::Dir).cmp(&(a.0 == Kind::Dir))
    } else {
        Ordering::Equal
    };
    // Size and date: largest / newest first, like Storage.
    let key = match s.order {
        Order::Name => Ordering::Equal,
        Order::Size => b.2.cmp(&a.2),
        Order::Date => b.3.cmp(&a.3),
    };
    let by = key.then_with(|| dir::name_cmp(a.1, b.1));
    dirs.then(if s.reverse { by.reverse() } else { by })
}

/// Reverse the order of the entries at `depth` in `rows` (one folder),
/// each keeping its opened rows below it, and the same inside every opened
/// folder; folders stay first when `dirs_first`. In place, O(n).
fn reverse_rows(rows: &mut [Row], depth: u16, dirs_first: bool) {
    let split = if dirs_first {
        rows.iter()
            .position(|r| r.depth == depth && r.entry.kind != Kind::Dir)
            .unwrap_or(rows.len())
    } else {
        0
    };
    let (dirs, rest) = rows.split_at_mut(split);
    for part in [dirs, rest] {
        // Reversing the whole part puts the entries in the new order, but
        // each entry now comes after its own opened rows (reversed too):
        // turn every such block around again and repeat inside it.
        part.reverse();
        let mut start = 0;
        while start < part.len() {
            let head = start
                + part[start..]
                    .iter()
                    .position(|r| r.depth == depth)
                    .expect("every block ends with its entry");
            part[start..=head].reverse();
            if head > start {
                reverse_rows(&mut part[start + 1..=head], depth + 1, dirs_first);
            }
            start = head + 1;
        }
    }
}

fn rows(entries: Vec<Entry>, depth: u16, folder: u32) -> Vec<Row> {
    entries
        .into_iter()
        .map(|entry| Row {
            entry,
            depth,
            open: None,
            folder,
            meta: None,
            counted: false,
            marked: false,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn shown(l: &Listing) -> Vec<String> {
        l.rows
            .iter()
            .map(|r| {
                let name = String::from_utf8_lossy(&r.entry.name);
                format!("{}{name}", "  ".repeat(r.depth.into()))
            })
            .collect()
    }

    fn sample() -> TestDir {
        let t = TestDir::new();
        t.write("root/a/one", b"");
        t.write("root/a/deep/two", b"");
        t.write("root/b", b"");
        t.write("root/c/three", b"");
        t
    }

    #[test]
    fn stat_reads_the_execute_bit_and_a_resort_keeps_it() {
        let t = TestDir::new();
        t.write("d/run.jpg", b"#!/bin/sh\n");
        t.write("d/photo.jpg", b"x");
        std::fs::set_permissions(t.path("d/run.jpg"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        std::fs::set_permissions(
            t.path("d/photo.jpg"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let mut l = Listing::open(&t.path("d"), Sorting::default()).unwrap();
        let exec = |l: &mut Listing, name: &str| {
            let i = l
                .rows
                .iter()
                .position(|r| &*r.entry.name == name.as_bytes())
                .unwrap();
            l.stat(i).exec
        };
        assert!(exec(&mut l, "run.jpg") && !exec(&mut l, "photo.jpg"));
        l.resort(Sorting {
            order: Order::Size,
            ..Sorting::default()
        });
        let kept = |l: &Listing, name: &str| {
            l.rows
                .iter()
                .find(|r| &*r.entry.name == name.as_bytes())
                .and_then(|r| r.meta)
                .map(|m| m.exec)
        };
        assert_eq!(
            (kept(&l, "run.jpg"), kept(&l, "photo.jpg")),
            (Some(true), Some(false))
        );
    }

    #[test]
    fn expand_and_collapse_inline() {
        let t = sample();
        let mut l = Listing::open(&t.path("root"), Sorting::default()).unwrap();
        assert_eq!(shown(&l), ["a", "b", "c"]);
        assert!(l.expand(0).unwrap());
        assert!(!l.expand(0).unwrap(), "already open");
        assert_eq!(shown(&l), ["a", "  deep", "  one", "b", "c"]);
        assert!(l.expand(1).unwrap());
        assert_eq!(shown(&l), ["a", "  deep", "    two", "  one", "b", "c"]);
        assert_eq!(l.path(2), t.path("root/a/deep/two"));
        assert_eq!(l.parent(2), Some(1));
        assert_eq!(l.parent(3), Some(0));
        assert_eq!(l.parent(4), None);
        assert!(!l.expand(4).unwrap(), "a file does not open");
        assert!(l.expand(5).unwrap());
        assert_eq!(l.path(6), t.path("root/c/three"));
        // Closing `a` removes everything below it and closes both folders.
        assert!(l.collapse(0));
        assert!(!l.collapse(0));
        assert_eq!(shown(&l), ["a", "b", "c", "  three"]);
        assert!(l.folders[1].fd.is_none() && l.folders[2].fd.is_none());
        assert!(l.folders[0].fd.is_some() && l.folders[3].fd.is_some());
        // And it opens again.
        assert!(l.expand(0).unwrap());
        assert_eq!(l.rows[1].depth, 1);
    }

    #[test]
    fn sorting_keeps_open_folders_together() {
        let t = sample();
        t.write("root/.hidden", b"");
        t.write("root/big", &[0u8; 5000]);
        let mut l = Listing::open(&t.path("root"), Sorting::default()).unwrap();
        assert_eq!(
            shown(&l),
            [".hidden", "a", "b", "big", "c"],
            "mixed by name"
        );
        l.expand(1).unwrap();
        let s = Sorting {
            dirs_first: true,
            ..Sorting::default()
        };
        l.resort(s);
        assert_eq!(
            shown(&l),
            ["a", "  deep", "  one", "c", ".hidden", "b", "big"]
        );
        l.resort(Sorting {
            order: Order::Size,
            ..Sorting::default()
        });
        assert_eq!(l.rows[0].entry.name.as_ref(), b"big", "largest first");
        let a = l
            .rows
            .iter()
            .position(|r| r.entry.name.as_ref() == b"a")
            .unwrap();
        assert_eq!(l.rows[a + 1].depth, 1, "children stay below their folder");
        l.resort(Sorting {
            reverse: true,
            ..Sorting::default()
        });
        assert_eq!(l.rows[0].entry.name.as_ref(), b"c");
    }

    #[test]
    fn reversing_equals_sorting_in_reverse() {
        let t = sample();
        t.write("root/b2", b"12345");
        t.write("root/d/x", b"");
        t.write("root/a/deep/three", b"123");
        // `a` and `a/deep` open, rows as (depth, name).
        let open = |s: Sorting| {
            let mut l = Listing::open(&t.path("root"), s).unwrap();
            for name in [&b"a"[..], b"deep"] {
                let i = l.rows.iter().position(|r| &*r.entry.name == name).unwrap();
                l.expand(i).unwrap();
            }
            l
        };
        let shown = |l: &Listing| -> Vec<(u16, Arc<[u8]>)> {
            l.rows
                .iter()
                .map(|r| (r.depth, r.entry.name.clone()))
                .collect()
        };
        for dirs_first in [false, true] {
            for order in [Order::Name, Order::Size, Order::Date] {
                let s = Sorting {
                    order,
                    reverse: false,
                    dirs_first,
                };
                let rev = Sorting { reverse: true, ..s };
                let mut l = open(s);
                l.resort(rev);
                assert_eq!(shown(&l), shown(&open(rev)), "{order:?} {dirs_first}");
                l.resort(s);
                assert_eq!(shown(&l), shown(&open(s)), "back: {order:?} {dirs_first}");
            }
        }
    }

    /// Wait for a background sort (tests only).
    fn settle_now(l: &mut Listing) {
        let start = std::time::Instant::now();
        while l.sorting_busy() {
            l.poll_sort();
            assert!(start.elapsed().as_secs() < 30, "sort never finished");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// A folder with `n` files `f00000`.. of growing size, plus folder `sub`.
    fn many(n: usize) -> TestDir {
        let t = TestDir::new();
        std::fs::create_dir_all(t.path("root/sub")).unwrap();
        t.write("root/sub/inner", b"");
        for i in 0..n {
            std::fs::write(t.path(&format!("root/f{i:05}")), vec![b'x'; i % 97]).unwrap();
        }
        t
    }

    #[test]
    fn big_lists_sort_in_the_background_with_the_same_result() {
        let n = SORT_IN_BACKGROUND + 500;
        let t = many(n);
        let shown = |l: &Listing| -> Vec<(u16, Arc<[u8]>)> {
            l.rows
                .iter()
                .map(|r| (r.depth, r.entry.name.clone()))
                .collect()
        };
        for order in [Order::Name, Order::Size, Order::Date] {
            let s = Sorting {
                order,
                reverse: order == Order::Name,
                dirs_first: true,
            };
            // Opening sorts by name at once; size and date follow.
            let mut l = Listing::open(&t.path("root"), s).unwrap();
            assert_eq!(l.sorting_busy(), order != Order::Name, "{order:?}");
            settle_now(&mut l);
            assert_eq!(l.applied, Some(s));
            let sub = l
                .rows
                .iter()
                .position(|r| &*r.entry.name == b"sub")
                .unwrap();
            assert_eq!(sub, 0, "folders first");
            l.expand(0).unwrap();
            settle_now(&mut l);
            // From name to `s` in the background equals sorting it directly.
            let mut back = Listing::open(&t.path("root"), Sorting::default()).unwrap();
            let sub = back
                .rows
                .iter()
                .position(|r| &*r.entry.name == b"sub")
                .unwrap();
            assert!(back.expand(sub).unwrap());
            back.resort(s);
            assert!(back.sorting_busy(), "{n} rows go to the background");
            assert_eq!(
                back.rows[0].entry.name.as_ref(),
                b"f00000",
                "old order meanwhile"
            );
            settle_now(&mut back);
            assert!(shown(&back) == shown(&l), "{order:?}: same order");
        }
    }

    #[test]
    fn changes_restart_a_running_sort_and_closing_cancels_it() {
        let t = many(SORT_IN_BACKGROUND + 10);
        let mut l = Listing::open(&t.path("root"), Sorting::default()).unwrap();
        let size = Sorting {
            order: Order::Size,
            ..Sorting::default()
        };
        l.resort(size);
        assert!(l.sorting_busy());
        // Opening a folder meanwhile: the sort restarts on the new rows.
        let sub = l
            .rows
            .iter()
            .position(|r| &*r.entry.name == b"sub")
            .unwrap();
        l.expand(sub).unwrap();
        assert!(l.sorting_busy());
        settle_now(&mut l);
        let sub = l
            .rows
            .iter()
            .position(|r| &*r.entry.name == b"sub")
            .unwrap();
        assert_eq!(
            &*l.rows[sub + 1].entry.name,
            b"inner",
            "child below its folder"
        );
        assert_eq!(l.rows.len(), SORT_IN_BACKGROUND + 12);
        // Asking for the old order again stops the sort at once.
        l.resort(Sorting::default());
        assert!(l.sorting_busy());
        l.resort(size);
        assert!(!l.sorting_busy(), "already in that order: nothing to do");
        assert!(!l.poll_sort());
        // Dropping the list stops its thread (no hang, no panic).
        l.resort(Sorting::default());
        drop(l);
    }

    #[test]
    fn details_are_read_per_row() {
        let t = sample();
        t.write("root/b", b"12345");
        let mut l = Listing::open(&t.path("root"), Sorting::default()).unwrap();
        assert!(
            l.rows.iter().all(|r| r.meta.is_none()),
            "nothing read up front"
        );
        let b = 1;
        assert_eq!(l.stat(b).size, 5);
        l.count(0);
        assert_eq!(l.rows[0].meta.unwrap().items, Some(2));
        l.count(2);
        assert_eq!(l.rows[2].meta.unwrap().items, Some(1));
        assert!(
            l.rows[1].meta.unwrap().items.is_none(),
            "files have no count"
        );
    }

    #[test]
    fn repeated_open_and_close_does_not_grow() {
        let t = sample();
        let mut l = Listing::open(&t.path("root"), Sorting::default()).unwrap();
        for _ in 0..10_000 {
            assert!(l.expand(0).unwrap());
            assert!(l.expand(1).unwrap(), "nested `deep`");
            assert!(l.collapse(0));
        }
        assert!(l.folders.len() <= 3, "{} slots", l.folders.len());
        assert!(l.folders.capacity() <= 4);
        // Reused slots still point at the right folders.
        l.expand(0).unwrap();
        l.expand(1).unwrap();
        l.expand(5).unwrap();
        assert_eq!(l.path(2), t.path("root/a/deep/two"));
        assert_eq!(l.path(6), t.path("root/c/three"));
        assert_eq!(l.folders.len(), 4);
    }

    #[test]
    fn removing_rows_takes_their_children_and_recounts_the_parent() {
        let t = sample();
        let mut l = Listing::open(&t.path("root"), Sorting::default()).unwrap();
        l.expand(0).unwrap(); // a: deep, one
        l.expand(1).unwrap(); // a/deep: two
        assert_eq!(shown(&l), ["a", "  deep", "    two", "  one", "b", "c"]);
        l.count(0);
        assert_eq!(l.rows[0].meta.unwrap().items, Some(2));
        let gone = [t.path("root/a/deep"), t.path("root/c"), t.path("root/nope")]
            .into_iter()
            .collect();
        assert_eq!(l.remove(&gone), 3, "deep, its child two, and c");
        assert_eq!(shown(&l), ["a", "  one", "b"]);
        assert!(
            !l.rows[0].counted && l.rows[0].meta.is_none(),
            "a counts again"
        );
        assert_eq!(l.free.len(), 1, "the slot of `deep` is free");
        assert_eq!(l.path(1), t.path("root/a/one"));
    }

    #[test]
    fn renamed_and_added_rows_go_to_their_sorted_place() {
        let t = sample();
        let mut l = Listing::open(&t.path("root"), Sorting::default()).unwrap();
        l.expand(0).unwrap(); // a: deep, one
        l.expand(1).unwrap(); // a/deep: two
        assert_eq!(shown(&l), ["a", "  deep", "    two", "  one", "b", "c"]);
        // Rename the open folder `a` to `z`: it moves with its rows, and the
        // open folders inside get their new paths.
        std::fs::rename(t.path("root/a"), t.path("root/z")).unwrap();
        assert_eq!(l.renamed(0, b"a", b"z"), Some(2));
        assert_eq!(shown(&l), ["b", "c", "z", "  deep", "    two", "  one"]);
        assert_eq!(l.path(4), t.path("root/z/deep/two"));
        let deep = l.rows[3].open.unwrap();
        assert_eq!(l.folders[deep as usize].path, t.path("root/z/deep"));
        // New entries in the root and inside the open folder `z`.
        assert_eq!(l.added(0, b"bb", Kind::Dir), Some(1));
        let z = l.rows[3].open.unwrap();
        l.count(3);
        assert_eq!(l.added(z, b"new", Kind::File), Some(6));
        assert!(!l.rows[3].counted, "z counts its items again");
        assert_eq!(
            shown(&l),
            ["b", "bb", "c", "z", "  deep", "    two", "  new", "  one"]
        );
        assert_eq!(l.added(99, b"x", Kind::File), None, "folder not shown");
        assert_eq!(l.renamed(0, b"missing", b"x"), None);
    }

    #[test]
    fn symlinks_never_open_and_bad_folders_report_errors() {
        let t = sample();
        symlink(t.path("root/a"), t.path("root/link")).unwrap();
        symlink(t.path("root/link"), t.path("root/loop")).unwrap();
        let mut l = Listing::open(&t.path("root"), Sorting::default()).unwrap();
        let at = |l: &Listing, n: &str| l.rows.iter().position(|r| &*r.entry.name == n.as_bytes());
        let link = at(&l, "link").unwrap();
        assert!(!l.expand(link).unwrap());
        assert!(!l.expand(at(&l, "loop").unwrap()).unwrap());
        assert!(
            Listing::open(&t.path("root/link"), Sorting::default()).is_err(),
            "no symlink in the path"
        );
        if !rustix::process::geteuid().is_root() {
            let c = t.path("root/c");
            std::fs::set_permissions(&c, std::fs::Permissions::from_mode(0o000)).unwrap();
            let i = at(&l, "c").unwrap();
            assert!(l.expand(i).is_err());
            assert!(l.rows[i].open.is_none(), "stays closed");
            std::fs::set_permissions(&c, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    #[ignore = "timing: cargo test --release -- --ignored --nocapture"]
    fn big_folder_timing() {
        let t = TestDir::new();
        std::fs::create_dir(t.path("big")).unwrap();
        for i in 0..100_000 {
            std::fs::File::create(t.path(&format!("big/file-{i}.txt"))).unwrap();
        }
        let start = std::time::Instant::now();
        let l = Listing::open(&t.path("big"), Sorting::default()).unwrap();
        println!("100k: read + sort {:?}", start.elapsed());
        let mut big = Listing::open(&t.path("big"), Sorting::default()).unwrap();
        for order in [Order::Size, Order::Date, Order::Name] {
            let start = std::time::Instant::now();
            big.resort(Sorting {
                order,
                ..Sorting::default()
            });
            let asked = start.elapsed();
            while big.job.as_ref().is_some_and(|j| j.handle.is_none()) {
                big.poll_sort();
            }
            while !big.job.as_ref().is_some_and(SortJob::finished) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let t0 = std::time::Instant::now();
            assert!(big.poll_sort());
            println!("100k: applying the sorted order {:?}", t0.elapsed());
            println!(
                "100k: sort by {order:?}: key {asked:?}, done {:?}",
                start.elapsed()
            );
        }
        assert_eq!(l.rows.len(), 100_000);
        let mut l = l;
        for _ in 0..3 {
            let start = std::time::Instant::now();
            let s = Sorting {
                reverse: !l.sorting.reverse,
                ..l.sorting
            };
            l.resort(s);
            println!("100k: reverse {:?}", start.elapsed());
        }
    }
}
