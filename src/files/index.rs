//! The name index of `f` in Files: every name below a folder, read once on
//! a background thread, then searched in memory on every key. Read-only:
//! names, and `statx` for folders only, never file content.
//!
//! The walker is the scanner's: `getdents64`, subfolders opened with
//! `openat(O_NOFOLLOW)` from the parent fd, so symlinks are listed but never
//! entered, and folders on another disk are listed but not entered (the
//! scanner's same-disk rule). Hidden entries are skipped unless they are
//! shown. The index stops at [`BUDGET`] bytes of its own data.
//!
//! Layout: the folded names one after the other (see
//! [`crate::files::search::fold_into`]) in pages of [`CHUNK`] names, and
//! per name its start, length, first byte, parent, kind, depth and a mask
//! of its bytes; names that differ from their folded form are kept as
//! written as well. The walk adds each folder's names right away (a folder
//! comes before its subfolders), so the memory is the index itself, and
//! no page is ever copied to grow. The names of one folder are contiguous,
//! so a path is found by walking from the root.
//!
//! A search ([`Index::find`]) runs over blocks of names in parallel: the
//! mask rejects most names before a byte is compared, and each block keeps
//! only its best [`TOP`] hits. [`Finder`] runs searches off the UI thread,
//! a newer query stopping an older one.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rayon::prelude::*;
use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RawDir, StatxFlags, openat, statx};

use crate::core::fsops;
use crate::files::dir::Kind;
use crate::files::search::{
    CONTAINS, IN_ORDER, PREFIX, Plan, Query, SAME, background_pool, fold_into, mask_of,
};
use crate::storage::scan::{SameFs, raise_fd_limit, same_fs_filter};

/// The index stops when its own data reaches this many bytes.
pub const BUDGET: usize = 80_000_000;
/// Rows a search returns, at most: the best ones.
pub const TOP: usize = 500;
/// An index older than this is built again when `f` is pressed.
pub const MAX_AGE: Duration = Duration::from_secs(600);
/// An old index up to this size stays usable while a new one is built;
/// a bigger one goes first (two at once would double the memory).
pub const KEEP_OLD: usize = 20_000_000;
/// The hits of a search are kept, to narrow the next longer query, up to
/// this many.
const KEEP_HITS: usize = 2_000_000;
/// Names per parallel block of a search.
const CHUNK: usize = 8192;
/// Bytes per name besides the name: start, parent, kind, depth, mask,
/// first byte, length.
const PER_NAME: usize = 4 + 4 + 1 + 1 + 4 + 1 + 1;
/// No entry: the parent of a name right in the indexed folder.
const NONE: u32 = u32::MAX;
/// Kind bit: the name differs from its folded form.
const ORIGINAL: u8 = 0x80;

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const MASK: StatxFlags = StatxFlags::TYPE.union(StatxFlags::MNT_ID);

fn code(kind: Kind) -> u8 {
    match kind {
        Kind::File => 0,
        Kind::Dir => 1,
        Kind::Symlink => 2,
        Kind::Other => 3,
    }
}

fn kind_of_code(c: u8) -> Kind {
    match c & !ORIGINAL {
        0 => Kind::File,
        1 => Kind::Dir,
        2 => Kind::Symlink,
        _ => Kind::Other,
    }
}

fn kind_of_mode(mode: u32) -> Kind {
    match FileType::from_raw_mode(mode) {
        FileType::Directory => Kind::Dir,
        FileType::RegularFile => Kind::File,
        FileType::Symlink => Kind::Symlink,
        _ => Kind::Other,
    }
}

pub struct Index {
    /// The indexed folder.
    pub root: PathBuf,
    /// Hidden entries were read too.
    pub hidden: bool,
    /// Folders that could not be read.
    pub unreadable: u64,
    /// Stopped at [`BUDGET`]: not every name is in it.
    pub full: bool,
    built: Instant,
    /// [`crate::core::log::planned`] when the build started.
    planned: u64,
    /// The folded names, [`CHUNK`] names per page.
    pages: Vec<String>,
    /// Where name `i` starts in its page.
    starts: Vec<u32>,
    parent: Vec<u32>,
    kind: Vec<u8>,
    depth: Vec<u8>,
    masks: Vec<u32>,
    /// Per name its first (folded) byte and its length (at most 255): a
    /// search of one byte and the ranking read only these, not the names.
    first: Vec<u8>,
    lens: Vec<u8>,
    /// The names that differ from their folded form, as written: entry
    /// ids (ascending), starts in `originals` (one more at the end).
    orig_ids: Vec<u32>,
    orig_starts: Vec<u32>,
    originals: Vec<u8>,
    /// Per folder read: (its entry, first name, names), by entry.
    dirs: Vec<(u32, u32, u32)>,
    /// The answers to queries of one byte (see [`SINGLES`]), made with the
    /// index: the first key typed is the one that matches most names.
    singles: Vec<(u8, Found)>,
}

/// The one-byte queries answered ahead, and `*` (every name).
const SINGLES: &[u8] = b"abcdefghijklmnopqrstuvwxyz.-_ *";

/// What [`Index::find`] found.
#[derive(Clone)]
pub struct Found {
    pub total: usize,
    /// The best [`TOP`], best first.
    pub top: Vec<u32>,
    /// Every hit, when there are at most [`KEEP_HITS`].
    pub ids: Option<Vec<u32>>,
    /// `ids` hold the names with the letters in order too.
    pub ordered: bool,
    /// The search stopped at [`TOP`] names with the letters in order:
    /// there may be more than `total`.
    pub more: bool,
}

/// The hits of one block of a search: all counted, the best [`TOP`] kept.
struct Part {
    total: usize,
    ids: Vec<u32>,
    top: Vec<u64>,
    /// The rank a hit must beat to be kept, once [`TOP`] are.
    worst: u64,
}

impl Part {
    fn new() -> Part {
        Part {
            total: 0,
            ids: Vec::new(),
            top: Vec::new(),
            worst: u64::MAX,
        }
    }

    fn add(&mut self, ix: &Index, i: usize, class: u8) {
        self.total += 1;
        if self.total <= KEEP_HITS {
            self.ids.push(i as u32);
        }
        let key = rank(class, ix.depth[i], ix.lens[i], i);
        if key < self.worst {
            self.top.push(key);
            if self.top.len() == 2 * TOP {
                self.top.select_nth_unstable(TOP - 1);
                self.top.truncate(TOP);
                self.worst = self.top[TOP - 1];
            }
        }
    }
}

/// Sort key of a hit: how it matches, then shallow, then short names.
fn rank(class: u8, depth: u8, len: u8, id: usize) -> u64 {
    (u64::from(class) << 62) | (u64::from(depth) << 54) | (u64::from(len) << 32) | id as u64
}

impl Index {
    pub fn len(&self) -> usize {
        self.kind.len()
    }

    /// Memory of the data, in bytes.
    pub fn bytes(&self) -> usize {
        self.pages.iter().map(String::capacity).sum::<usize>()
            + 4 * (self.starts.capacity() + self.parent.capacity())
            + self.kind.capacity()
            + self.depth.capacity()
            + 4 * self.masks.capacity()
            + self.first.capacity()
            + self.lens.capacity()
            + 4 * (self.orig_ids.capacity() + self.orig_starts.capacity())
            + self.originals.capacity()
            + 12 * self.dirs.capacity()
            + self
                .singles
                .iter()
                .map(|(_, f)| 4 * (f.top.capacity() + f.ids.as_ref().map_or(0, Vec::capacity)))
                .sum::<usize>()
    }

    /// How long ago it was built.
    pub fn age(&self) -> Duration {
        self.built.elapsed()
    }

    /// Older than [`MAX_AGE`], or this program changed files since (any
    /// action it logs).
    pub fn stale(&self) -> bool {
        self.age() >= MAX_AGE || crate::core::log::planned() != self.planned
    }

    fn folded(&self, i: usize) -> &[u8] {
        let start = self.starts[i] as usize;
        &self.pages[i / CHUNK].as_bytes()[start..start + usize::from(self.lens[i])]
    }

    /// Name `i` as written.
    pub fn name(&self, i: usize) -> &[u8] {
        if self.kind[i] & ORIGINAL == 0 {
            return self.folded(i);
        }
        match self.orig_ids.binary_search(&(i as u32)) {
            Ok(k) => {
                &self.originals[self.orig_starts[k] as usize..self.orig_starts[k + 1] as usize]
            }
            Err(_) => self.folded(i),
        }
    }

    pub fn kind(&self, i: usize) -> Kind {
        kind_of_code(self.kind[i])
    }

    pub fn path(&self, i: usize) -> PathBuf {
        let mut parts = vec![i];
        let mut at = self.parent[i];
        while at != NONE {
            parts.push(at as usize);
            at = self.parent[at as usize];
        }
        let mut p = self.root.clone();
        for &k in parts.iter().rev() {
            p.push(OsStr::from_bytes(self.name(k)));
        }
        p
    }

    /// The entry of the folder `dir`: `Some(None)` for the indexed folder
    /// itself, `None` when `dir` is not a folder in the index.
    pub fn lookup(&self, dir: &Path) -> Option<Option<u32>> {
        let rel = dir.strip_prefix(&self.root).ok()?;
        let mut at = NONE;
        for c in rel.components() {
            let Component::Normal(name) = c else {
                return None;
            };
            at = self.child(at, name.as_bytes())?;
            if self.kind(at as usize) != Kind::Dir {
                return None;
            }
        }
        Some((at != NONE).then_some(at))
    }

    fn child(&self, parent: u32, name: &[u8]) -> Option<u32> {
        let k = self.dirs.partition_point(|d| d.0 < parent);
        let &(p, first, len) = self.dirs.get(k)?;
        if p != parent {
            return None;
        }
        (first..first + len).find(|&i| self.name(i as usize) == name)
    }

    /// Every entry below the folder entry `dir`, ascending.
    pub fn below(&self, dir: u32) -> Vec<u32> {
        // A parent always comes before its names.
        let mut inside = vec![false; self.len()];
        let mut out = Vec::new();
        for i in 0..self.len() {
            let p = self.parent[i];
            if p != NONE && (p == dir || inside[p as usize]) {
                inside[i] = true;
                out.push(i as u32);
            }
        }
        out
    }

    /// The names that match `q`, among `scope` (every name when `None`).
    /// `prev`: the hits of a query this one narrows, and whether they hold
    /// the names with the letters in order too. Names with the letters in
    /// order count only when fewer than [`TOP`] hold the text (they would
    /// not be shown otherwise), and only until [`TOP`] of them are found
    /// (most short queries have their letters in order in very many
    /// names). `None` when `stop` said so meanwhile.
    pub fn find(
        &self,
        q: &Query,
        scope: Option<&[u32]>,
        prev: Option<(&[u32], bool)>,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Option<Found> {
        // Earlier hits: only those, unless that is most names (one pass over
        // all is faster then).
        let prev = prev.filter(|(ids, _)| scope.is_some() || ids.len() * 2 < self.len());
        let plan = q.plan();
        let ahead = match plan {
            Plan::Single(c) => Some(c),
            Plan::All => Some(b'*'),
            _ => None,
        };
        if let (None, Some(c)) = (scope, ahead)
            && let Some((_, found)) = self.singles.iter().find(|s| s.0 == c)
        {
            return (!stop()).then(|| found.clone());
        }
        let capital = q.needs_capital();
        // The mask; for a query with a capital only names with one.
        let may = |i: usize| {
            self.masks[i] & q.need == q.need && (!capital || self.kind[i] & ORIGINAL != 0)
        };
        let compared = |i: usize| {
            if q.exact {
                self.name(i)
            } else {
                self.folded(i)
            }
        };
        let holds = |i: usize| {
            if !may(i) {
                return None;
            }
            match plan {
                // The mask said the name holds the byte: only where.
                Plan::Single(c) => Some(match self.first[i] == c {
                    false => CONTAINS,
                    true if self.lens[i] == 1 => SAME,
                    true => PREFIX,
                }),
                _ => q.holds(compared(i)),
            }
        };
        let mut parts = match prev.map(|p| p.0).or(scope) {
            Some(ids) => self.each(ids, stop, holds),
            None if capital => self.each(&self.orig_ids, stop, holds),
            None => match plan {
                Plan::Holds { text, glob } if !q.exact && text.len() >= 2 => {
                    self.scan(text, glob, stop)
                }
                _ => self.range(stop, holds),
            },
        };
        let held: usize = parts.iter().map(|p| p.total).sum();
        let mut ordered = !q.in_order();
        let mut more = false;
        if q.in_order() && held < TOP {
            // Fewer than TOP hold the text (these are not counted again):
            // the names with the letters in order, until TOP more are found.
            let mut skip: Vec<u32> = parts.iter().flat_map(|p| p.ids.iter().copied()).collect();
            skip.sort_unstable();
            let counted = AtomicUsize::new(0);
            let enough = || stop() || counted.load(Relaxed) >= TOP;
            let letters = |i: usize| {
                let hit =
                    may(i) && q.letters(compared(i)) && skip.binary_search(&(i as u32)).is_err();
                if hit {
                    counted.fetch_add(1, Relaxed);
                }
                hit.then_some(IN_ORDER)
            };
            parts.extend(match (prev, scope) {
                (Some((ids, true)), _) | (_, Some(ids)) => self.each(ids, &enough, letters),
                _ if capital => self.each(&self.orig_ids, &enough, letters),
                _ => match plan {
                    Plan::Holds { text, .. } if !q.exact && text.is_ascii() => {
                        self.in_order(text.as_bytes(), may, &skip, &counted, &enough)
                    }
                    _ => self.range(&enough, letters),
                },
            });
            more = counted.load(Relaxed) >= TOP;
            ordered = !more;
        }
        if stop() {
            return None;
        }
        let total = parts.iter().map(|p| p.total).sum();
        let mut top: Vec<u64> = parts.iter().flat_map(|p| p.top.iter().copied()).collect();
        if top.len() > TOP {
            top.select_nth_unstable(TOP - 1);
            top.truncate(TOP);
        }
        top.sort_unstable();
        // Kept only when a next query would use them (see `prev` above).
        let keep = total <= KEEP_HITS && (scope.is_some() || total * 2 < self.len());
        let ids = keep.then(|| parts.into_iter().flat_map(|p| p.ids).collect());
        Some(Found {
            total,
            top: top.into_iter().map(|k| k as u32).collect(),
            ids,
            ordered,
            more,
        })
    }

    /// The names (folded) with the bytes of `q` in order, but not those in
    /// `skip` (sorted). Per block, one pass per byte of `q` marks where it
    /// stands (a bit per place); then each name is a few looks at those
    /// bits instead of a walk over its bytes.
    fn in_order(
        &self,
        q: &[u8],
        may: impl Fn(usize) -> bool + Sync,
        skip: &[u32],
        counted: &AtomicUsize,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Vec<Part> {
        (0..self.len().div_ceil(CHUNK))
            .into_par_iter()
            .map(|c| {
                let mut p = Part::new();
                if stop() {
                    return p;
                }
                let (a, b) = (c * CHUNK, ((c + 1) * CHUNK).min(self.len()));
                let hay = self.pages[c].as_bytes();
                let mut maps: Vec<(u8, Vec<u64>)> = Vec::new();
                for &byte in q {
                    if !maps.iter().any(|m| m.0 == byte) {
                        maps.push((byte, places(hay, byte)));
                    }
                }
                let order: Vec<&[u64]> = q
                    .iter()
                    .filter_map(|byte| maps.iter().find(|m| m.0 == *byte))
                    .map(|m| m.1.as_slice())
                    .collect();
                for i in a..b {
                    if i % 1024 == 1023 && stop() {
                        break;
                    }
                    if !may(i) {
                        continue;
                    }
                    let mut at = self.starts[i] as usize;
                    let end = at + usize::from(self.lens[i]);
                    let mut found = true;
                    for map in &order {
                        match next_bit(map, at, end) {
                            Some(k) => at = k + 1,
                            None => {
                                found = false;
                                break;
                            }
                        }
                    }
                    if found && skip.binary_search(&(i as u32)).is_err() {
                        p.add(self, i, IN_ORDER);
                        counted.fetch_add(1, Relaxed);
                    }
                }
                p
            })
            .collect()
    }

    /// `test` on the names `ids`, in blocks in parallel.
    fn each(
        &self,
        ids: &[u32],
        stop: &(dyn Fn() -> bool + Sync),
        test: impl Fn(usize) -> Option<u8> + Sync,
    ) -> Vec<Part> {
        ids.par_chunks(CHUNK)
            .map(|c| {
                let mut p = Part::new();
                if !stop() {
                    for (k, &i) in c.iter().enumerate() {
                        if k % 1024 == 1023 && stop() {
                            break;
                        }
                        if let Some(class) = test(i as usize) {
                            p.add(self, i as usize, class);
                        }
                    }
                }
                p
            })
            .collect()
    }

    /// `test` on every name, in blocks in parallel.
    fn range(
        &self,
        stop: &(dyn Fn() -> bool + Sync),
        test: impl Fn(usize) -> Option<u8> + Sync,
    ) -> Vec<Part> {
        (0..self.len().div_ceil(CHUNK))
            .into_par_iter()
            .map(|c| {
                let mut p = Part::new();
                if !stop() {
                    for i in c * CHUNK..((c + 1) * CHUNK).min(self.len()) {
                        if i % 1024 == 1023 && stop() {
                            break;
                        }
                        if let Some(class) = test(i) {
                            p.add(self, i, class);
                        }
                    }
                }
                p
            })
            .collect()
    }

    /// The names (folded) that hold `text` (of at least two bytes): one
    /// pass over the names of a block at once (they lie one after the
    /// other) for where its first two bytes stand, then a look at each such
    /// place; a match across two names does not count. A glob's match is
    /// always [`CONTAINS`].
    fn scan(&self, text: &str, glob: bool, stop: &(dyn Fn() -> bool + Sync)) -> Vec<Part> {
        let q = text.as_bytes();
        (0..self.len().div_ceil(CHUNK))
            .into_par_iter()
            .map(|c| {
                let mut p = Part::new();
                if stop() {
                    return p;
                }
                let hay = self.pages[c].as_bytes();
                // The name a match is in, and where the last counted ends.
                let (mut e, mut done) = (c * CHUNK, 0);
                let end = |e: usize| self.starts[e] as usize + usize::from(self.lens[e]);
                pairs(hay, q[0], q[1], |at| {
                    if at < done {
                        return;
                    }
                    while end(e) <= at {
                        e += 1;
                    }
                    let (ns, ne) = (self.starts[e] as usize, end(e));
                    if at + q.len() > ne || !hay[at..].starts_with(q) {
                        return;
                    }
                    let class = match at - ns {
                        _ if glob => CONTAINS,
                        0 if ne - ns == q.len() => SAME,
                        0 => PREFIX,
                        _ => CONTAINS,
                    };
                    p.add(self, e, class);
                    done = ne;
                });
                p
            })
            .collect()
    }

    /// Read every name below `base` (blocking: [`Build`] runs it in the
    /// background).
    pub fn build(
        base: &Path,
        hidden: bool,
        cancel: Arc<AtomicBool>,
        names: Arc<AtomicUsize>,
    ) -> Result<Index, String> {
        Index::build_within(base, hidden, cancel, names, BUDGET)
    }

    fn build_within(
        base: &Path,
        hidden: bool,
        cancel: Arc<AtomicBool>,
        names: Arc<AtomicUsize>,
        budget: usize,
    ) -> Result<Index, String> {
        let started = Instant::now();
        let planned = crate::core::log::planned();
        let fd = fsops::open_dir_strict(base)
            .map_err(|e| format!("Cannot open {}: {e}", base.display()))?;
        let st = statx(&fd, c"", AtFlags::EMPTY_PATH, MASK).map_err(|e| e.to_string())?;
        raise_fd_limit();
        let walk = Walk {
            same_fs: same_fs_filter(&st),
            hidden,
            cancel,
            store: Mutex::new(Store::default()),
            names,
            bytes: AtomicUsize::new(0),
            budget,
            full: AtomicBool::new(false),
            unreadable: AtomicU64::new(0),
        };
        let pool = background_pool("index")?;
        pool.scope(|s| walk_dir(s, &walk, fd, NONE, 0));
        if walk.cancel.load(Relaxed) {
            return Err("Cancelled.".to_owned());
        }
        let mut ix = walk
            .store
            .into_inner()
            .map_err(|_| "The index could not be built.".to_owned())?
            .finish();
        let cancel = &walk.cancel;
        let stop = || cancel.load(Relaxed);
        let singles: Vec<(u8, Found)> = pool.install(|| {
            SINGLES
                .iter()
                .filter_map(|&c| {
                    let q = Query::parse(std::str::from_utf8(&[c]).ok()?)?;
                    let mut found = ix.find(&q, None, None, &stop)?;
                    // Only a small set is worth keeping to narrow the next key.
                    if found.total * 16 >= ix.len() {
                        found.ids = None;
                    }
                    Some((c, found))
                })
                .collect()
        });
        if stop() {
            return Err("Cancelled.".to_owned());
        }
        ix.singles = singles;
        ix.root = base.to_owned();
        ix.hidden = hidden;
        ix.unreadable = walk.unreadable.load(Relaxed);
        ix.full = walk.full.load(Relaxed);
        ix.built = started;
        ix.planned = planned;
        Ok(ix)
    }
}

/// The names of one folder, as one task read them (until added to the
/// [`Store`]).
#[derive(Default)]
struct Block {
    folded: Vec<u8>,
    ends: Vec<u32>,
    kinds: Vec<u8>,
    masks: Vec<u32>,
    originals: Vec<(u32, Box<[u8]>)>,
}

/// The index's data as the walk adds it, one folder at a time.
#[derive(Default)]
struct Store {
    pages: Vec<String>,
    starts: Vec<u32>,
    parent: Vec<u32>,
    kind: Vec<u8>,
    depth: Vec<u8>,
    masks: Vec<u32>,
    first: Vec<u8>,
    lens: Vec<u8>,
    orig_ids: Vec<u32>,
    orig_starts: Vec<u32>,
    originals: Vec<u8>,
    dirs: Vec<(u32, u32, u32)>,
}

impl Store {
    /// Add the names of the folder entry `parent` (at `depth`); returns
    /// the id of its first name.
    fn add(&mut self, parent: u32, depth: u8, b: &Block) -> u32 {
        let first = self.kind.len() as u32;
        let mut from = 0;
        for (k, &end) in b.ends.iter().enumerate() {
            let name = &b.folded[from..end as usize];
            from = end as usize;
            if self.kind.len().is_multiple_of(CHUNK) {
                self.pages.push(String::with_capacity(CHUNK * 32));
            }
            let Some(page) = self.pages.last_mut() else {
                return first;
            };
            self.starts.push(page.len() as u32);
            match std::str::from_utf8(name) {
                Ok(text) => page.push_str(text),
                // Never: folding keeps names valid UTF-8.
                Err(_) => page.extend(std::iter::repeat_n('?', name.len())),
            }
            // A name has at most 255 bytes (NAME_MAX).
            self.lens.push(name.len().min(255) as u8);
            self.first.push(name.first().copied().unwrap_or(0));
            self.masks.push(b.masks[k]);
            self.kind.push(b.kinds[k]);
            self.parent.push(parent);
            self.depth.push(depth);
        }
        for (local, name) in &b.originals {
            self.orig_ids.push(first + local);
            self.orig_starts.push(self.originals.len() as u32);
            self.originals.extend_from_slice(name);
        }
        self.dirs.push((parent, first, b.kinds.len() as u32));
        first
    }

    fn finish(mut self) -> Index {
        self.orig_starts.push(self.originals.len() as u32);
        self.dirs.sort_unstable_by_key(|d| d.0);
        if let Some(page) = self.pages.last_mut() {
            page.shrink_to_fit();
        }
        Index {
            root: PathBuf::new(),
            hidden: false,
            unreadable: 0,
            full: false,
            built: Instant::now(),
            planned: 0,
            pages: self.pages,
            starts: self.starts,
            parent: self.parent,
            kind: self.kind,
            depth: self.depth,
            masks: self.masks,
            first: self.first,
            lens: self.lens,
            orig_ids: self.orig_ids,
            orig_starts: self.orig_starts,
            originals: self.originals,
            dirs: self.dirs,
            singles: Vec::new(),
        }
    }
}

struct Walk {
    same_fs: SameFs,
    hidden: bool,
    cancel: Arc<AtomicBool>,
    store: Mutex<Store>,
    /// Names read so far (for the screen).
    names: Arc<AtomicUsize>,
    bytes: AtomicUsize,
    budget: usize,
    full: AtomicBool,
    unreadable: AtomicU64,
}

impl Walk {
    fn stopped(&self) -> bool {
        self.cancel.load(Relaxed) || self.full.load(Relaxed)
    }

    /// Count `n` more bytes of data; `false` (and full) past the budget.
    fn spend(&self, n: usize) -> bool {
        if self.bytes.fetch_add(n, Relaxed) + n > self.budget {
            self.full.store(true, Relaxed);
            return false;
        }
        true
    }
}

std::thread_local! {
    static DIRENTS: RefCell<Vec<u8>> = RefCell::new(Vec::with_capacity(32 * 1024));
}

/// Read the folder `fd` (the entry `parent`, its names at `depth`), add its
/// names to the store, then its subfolders as new tasks.
fn walk_dir<'s>(s: &rayon::Scope<'s>, w: &'s Walk, fd: OwnedFd, parent: u32, depth: u8) {
    if w.stopped() {
        return;
    }
    let mut b = Block::default();
    let fd = Arc::new(fd);
    let mut subdirs: Vec<(u32, Box<[u8]>)> = Vec::new();
    DIRENTS.with_borrow_mut(|buf| {
        let mut dir = RawDir::new(&*fd, buf.spare_capacity_mut());
        while let Some(entry) = dir.next() {
            if w.stopped() {
                return;
            }
            let Ok(entry) = entry else {
                w.unreadable.fetch_add(1, Relaxed);
                return;
            };
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." || (!w.hidden && name.starts_with(b".")) {
                continue;
            }
            let listed = entry.file_type();
            let mut kind = match listed {
                FileType::Directory => Kind::Dir,
                FileType::RegularFile => Kind::File,
                FileType::Symlink => Kind::Symlink,
                _ => Kind::Other,
            };
            let mut enter = false;
            if matches!(listed, FileType::Directory | FileType::Unknown) {
                let Ok(st) = statx(&*fd, entry.file_name(), fsops::NOFOLLOW, MASK) else {
                    // Gone meanwhile: nothing to list.
                    continue;
                };
                kind = kind_of_mode(st.stx_mode.into());
                enter = kind == Kind::Dir && !w.same_fs.excludes(&st);
            }
            let start = b.folded.len();
            let differs = fold_into(&mut b.folded, name);
            let mut cost = name.len() + PER_NAME;
            if differs {
                cost += name.len() + 8;
            }
            if enter {
                cost += 12;
            }
            if !w.spend(cost) {
                b.folded.truncate(start);
                return;
            }
            let local = b.kinds.len() as u32;
            if differs {
                b.originals.push((local, name.into()));
            }
            b.masks.push(mask_of(&b.folded[start..]));
            b.ends.push(b.folded.len() as u32);
            b.kinds
                .push(code(kind) | if differs { ORIGINAL } else { 0 });
            if enter {
                subdirs.push((local, name.into()));
            }
        }
    });
    w.names.fetch_add(b.kinds.len(), Relaxed);
    let Ok(first) = w.store.lock().map(|mut store| store.add(parent, depth, &b)) else {
        return;
    };
    drop(b);
    for (local, name) in subdirs {
        let parent_fd = Arc::clone(&fd);
        s.spawn(move |s| {
            if w.stopped() {
                return;
            }
            let opened = openat(&*parent_fd, &*name, DIR_FLAGS, Mode::empty());
            drop(parent_fd);
            match opened {
                Ok(child) => walk_dir(s, w, child, first + local, depth.saturating_add(1)),
                Err(_) => {
                    w.unreadable.fetch_add(1, Relaxed);
                }
            }
        });
    }
}

/// Calls `found` with each place in `hay` where byte `a` stands right
/// before byte `b`, in order. Blocks of 32 bytes are compared at once (the
/// compiler turns the inner loop into vector instructions).
fn pairs(hay: &[u8], a: u8, b: u8, mut found: impl FnMut(usize)) {
    const W: usize = 32;
    let mut i = 0;
    while i + W < hay.len() {
        let (x, y) = (&hay[i..i + W], &hay[i + 1..i + W + 1]);
        let mut m = 0u32;
        for j in 0..W {
            m |= u32::from((x[j] == a) & (y[j] == b)) << j;
        }
        while m != 0 {
            found(i + m.trailing_zeros() as usize);
            m &= m - 1;
        }
        i += W;
    }
    for j in i..hay.len().saturating_sub(1) {
        if hay[j] == a && hay[j + 1] == b {
            found(j);
        }
    }
}

/// A bit per byte of `hay`: set where it is `byte`. Blocks of 32 bytes
/// are compared at once (as in [`pairs`]).
fn places(hay: &[u8], byte: u8) -> Vec<u64> {
    let half = |block: &[u8]| {
        let mut m = 0u32;
        for (j, &b) in block.iter().enumerate() {
            m |= u32::from(b == byte) << j;
        }
        u64::from(m)
    };
    let mut out = Vec::with_capacity(hay.len().div_ceil(64));
    let (blocks, rest) = hay.as_chunks::<64>();
    for block in blocks {
        let (lo, hi) = block.split_at(32);
        out.push(half(lo) | half(hi) << 32);
    }
    if !rest.is_empty() {
        let (lo, hi) = rest.split_at(rest.len().min(32));
        out.push(half(lo) | half(hi) << 32);
    }
    out
}

/// The first set bit of `map` in `from..end`.
fn next_bit(map: &[u64], from: usize, end: usize) -> Option<usize> {
    let mut at = from;
    while at < end {
        let (w, shift) = (at / 64, at % 64);
        let bits = map[w] >> shift;
        if bits != 0 {
            let k = at + bits.trailing_zeros() as usize;
            return (k < end).then_some(k);
        }
        at = (w + 1) * 64;
    }
    None
}

/// An index being built on a background thread; dropping it stops it.
pub struct Build {
    cancel: Arc<AtomicBool>,
    names: Arc<AtomicUsize>,
    job: Option<JoinHandle<Result<Index, String>>>,
}

impl Build {
    pub fn start(base: PathBuf, hidden: bool) -> Result<Build, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let names = Arc::new(AtomicUsize::new(0));
        let (c, n) = (Arc::clone(&cancel), Arc::clone(&names));
        let job = std::thread::Builder::new()
            .name("index".to_owned())
            .spawn(move || Index::build(&base, hidden, c, n))
            .map_err(|e| e.to_string())?;
        Ok(Build {
            cancel,
            names,
            job: Some(job),
        })
    }

    /// Names read so far.
    pub fn names(&self) -> usize {
        self.names.load(Relaxed)
    }

    /// The index once built (or why not); `None` while it runs.
    pub fn take(&mut self) -> Option<Result<Index, String>> {
        if !self.job.as_ref().is_some_and(JoinHandle::is_finished) {
            return None;
        }
        let job = self.job.take()?;
        Some(
            job.join()
                .unwrap_or_else(|_| Err("The index could not be built.".to_owned())),
        )
    }
}

impl Drop for Build {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

/// The answer to one query.
pub struct Answer {
    /// Which query (see [`Finder::ask`]).
    pub id: u64,
    pub total: usize,
    /// There may be more than `total` (see [`Found::more`]).
    pub more: bool,
    /// The best [`TOP`] hits, best first.
    pub rows: Vec<(PathBuf, Kind)>,
    pub took: Duration,
}

/// Searches an index on its own thread (and pool, one thread per core);
/// a newer query stops an older one. Dropping it stops the search.
pub struct Finder {
    asks: Sender<(u64, Query)>,
    answers: Receiver<Answer>,
    latest: Arc<AtomicU64>,
}

impl Finder {
    /// Search `index` (only below the folder entry `within`, if given).
    pub fn start(index: Arc<Index>, within: Option<u32>) -> Result<Finder, String> {
        let (asks, asked) = channel();
        let (tell, answers) = channel();
        let latest = Arc::new(AtomicU64::new(0));
        let l = Arc::clone(&latest);
        std::thread::Builder::new()
            .name("find".to_owned())
            .spawn(move || serve(&index, within, &asked, &tell, &l))
            .map_err(|e| e.to_string())?;
        Ok(Finder {
            asks,
            answers,
            latest,
        })
    }

    /// Search for `q`; `id` (rising) comes back in its [`Answer`].
    pub fn ask(&self, id: u64, q: Query) {
        self.latest.store(id, Relaxed);
        let _ = self.asks.send((id, q));
    }

    /// The newest answer that arrived, if any.
    pub fn answer(&self) -> Option<Answer> {
        self.answers.try_iter().last()
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        // Stops a running search; the thread ends with the channel.
        self.latest.store(u64::MAX, Relaxed);
    }
}

fn serve(
    index: &Index,
    within: Option<u32>,
    asked: &Receiver<(u64, Query)>,
    tell: &Sender<Answer>,
    latest: &AtomicU64,
) {
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let Ok(pool) = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|_| "find".to_owned())
        .build()
    else {
        return;
    };
    let scope = within.map(|d| index.below(d));
    let mut prev: Option<(Query, Vec<u32>, bool)> = None;
    while let Ok(mut ask) = asked.recv() {
        while let Ok(newer) = asked.try_recv() {
            ask = newer;
        }
        let (id, q) = ask;
        let started = Instant::now();
        let stop = || latest.load(Relaxed) != id;
        if stop() {
            continue;
        }
        let narrows = match &prev {
            Some((p, ids, ordered)) if q.narrows(p) => Some((ids.as_slice(), *ordered)),
            _ => None,
        };
        let Some(found) = pool.install(|| index.find(&q, scope.as_deref(), narrows, &stop)) else {
            continue;
        };
        let rows = found
            .top
            .iter()
            .map(|&i| (index.path(i as usize), index.kind(i as usize)))
            .collect();
        prev = found.ids.map(|ids| (q, ids, found.ordered));
        let answer = Answer {
            id,
            total: found.total,
            more: found.more,
            rows,
            took: started.elapsed(),
        };
        if tell.send(answer).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    fn built(base: &Path, hidden: bool) -> Index {
        Index::build(base, hidden, Arc::default(), Arc::new(AtomicUsize::new(0))).unwrap()
    }

    fn never() -> bool {
        false
    }

    /// The paths (below `ix.root`) that match `text`, best first.
    fn hits(ix: &Index, text: &str) -> Vec<String> {
        let q = Query::parse(text).unwrap();
        let found = ix.find(&q, None, None, &never).unwrap();
        assert_eq!(found.total, found.top.len(), "{text}: all shown");
        found
            .top
            .iter()
            .map(|&i| {
                ix.path(i as usize)
                    .strip_prefix(&ix.root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    #[test]
    fn lists_below_without_following_links_and_honors_hidden() {
        let t = TestDir::new();
        t.write("a/report.txt", b"x");
        t.write("a/b/c/Report-2.TXT", b"x");
        t.write("a/.hidden/report.txt", b"x");
        t.write(".dot/report.txt", b"x");
        t.write("other/report.txt", b"x");
        std::fs::create_dir(t.path("a/reports")).unwrap();
        // A link to a folder with matches, and a loop: listed, never entered.
        std::os::unix::fs::symlink(t.path("other"), t.path("a/report-link")).unwrap();
        std::os::unix::fs::symlink(t.path("a"), t.path("a/b/loop")).unwrap();
        let ix = built(&t.path("a"), false);
        assert_eq!(
            sorted(hits(&ix, "report")),
            ["b/c/Report-2.TXT", "report-link", "report.txt", "reports"]
        );
        let kinds: Vec<Kind> = ["b/c/Report-2.TXT", "report-link", "reports", "b/loop"]
            .iter()
            .map(|rel| {
                let i = (0..ix.len())
                    .find(|&i| ix.path(i) == ix.root.join(rel))
                    .unwrap();
                ix.kind(i)
            })
            .collect();
        assert_eq!(kinds, [Kind::File, Kind::Symlink, Kind::Dir, Kind::Symlink]);
        // With hidden entries.
        let ix = built(&t.path(""), true);
        assert_eq!(
            sorted(hits(&ix, "*.txt")),
            [
                ".dot/report.txt",
                "a/.hidden/report.txt",
                "a/b/c/Report-2.TXT",
                "a/report.txt",
                "other/report.txt"
            ]
        );
        assert!(!ix.full && ix.unreadable == 0);
    }

    #[test]
    fn the_best_hits_come_first() {
        let t = TestDir::new();
        for rel in [
            "deep/er/report",
            "my-report.pdf",
            "report.pdf",
            "r-e-p-o-r-t",
            "report",
            "zz/report",
        ] {
            t.write(rel, b"");
        }
        let ix = built(&t.path(""), false);
        assert_eq!(
            hits(&ix, "report"),
            [
                // The name itself (shallow first), starts with, contains,
                // letters in order.
                "report",
                "zz/report",
                "deep/er/report",
                "report.pdf",
                "my-report.pdf",
                "r-e-p-o-r-t"
            ]
        );
        assert_eq!(hits(&ix, "Report"), Vec::<String>::new());
    }

    #[test]
    fn odd_names_and_unreadable_folders() {
        use std::os::unix::fs::PermissionsExt;
        let t = TestDir::new();
        t.write("new\nline.log", b"");
        t.write("Zürich ÄRGER.log", b"");
        let odd = OsStr::from_bytes(b"bad\xffname.log");
        std::fs::write(t.path("").join(odd), b"").unwrap();
        t.write("locked/inside.log", b"");
        std::fs::set_permissions(t.path("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let ix = built(&t.path(""), false);
        std::fs::set_permissions(t.path("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let found = hits(&ix, "*.log");
        assert!(found.contains(&"new\nline.log".to_owned()));
        assert!(found.contains(&"Zürich ÄRGER.log".to_owned()));
        // Paths keep the bytes as written.
        let i = (0..ix.len())
            .find(|&i| ix.name(i).starts_with(b"bad"))
            .unwrap();
        assert_eq!(ix.path(i), t.path("").join(odd));
        assert_eq!(hits(&ix, "ärger"), ["Zürich ÄRGER.log"]);
        assert_eq!(hits(&ix, "ÄRGER"), ["Zürich ÄRGER.log"]);
        // Root can read a 000 folder; anyone else gets it counted.
        if rustix::process::geteuid().is_root() {
            assert_eq!(found.len(), 4);
        } else {
            assert_eq!(found.len(), 3);
            assert_eq!(ix.unreadable, 1);
        }
    }

    #[test]
    fn folders_are_found_by_path_and_a_search_can_stay_below_one() {
        let t = TestDir::new();
        t.write("a/b/note.md", b"");
        t.write("a/note.md", b"");
        t.write("c/note.md", b"");
        t.write("a/file", b"");
        let ix = Arc::new(built(&t.path(""), false));
        assert_eq!(ix.lookup(&t.path("")), Some(None));
        let a = ix.lookup(&t.path("a")).unwrap().unwrap();
        assert_eq!(ix.path(a as usize), t.path("a"));
        assert!(ix.lookup(&t.path("a/file")).is_none(), "not a folder");
        assert!(ix.lookup(&t.path("a/none")).is_none());
        assert!(ix.lookup(&t.path("elsewhere/..")).is_none());
        assert!(ix.lookup(Path::new("/")).is_none());
        let below: Vec<PathBuf> = ix.below(a).iter().map(|&i| ix.path(i as usize)).collect();
        assert_eq!(
            sorted(
                below
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect()
            ),
            sorted(
                ["a/b", "a/b/note.md", "a/note.md", "a/file"]
                    .iter()
                    .map(|r| t.path(r).to_string_lossy().into_owned())
                    .collect()
            )
        );
        let f = Finder::start(Arc::clone(&ix), Some(a)).unwrap();
        f.ask(1, Query::parse("note").unwrap());
        let answer = wait(&f);
        let mut got: Vec<PathBuf> = answer.rows.into_iter().map(|r| r.0).collect();
        got.sort();
        assert_eq!(got, [t.path("a/b/note.md"), t.path("a/note.md")]);
    }

    fn wait(f: &Finder) -> Answer {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(a) = f.answer() {
                return a;
            }
            assert!(Instant::now() < end, "no answer");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_longer_query_narrows_the_last_hits_with_the_same_result() {
        let t = TestDir::new();
        for i in 0..300 {
            t.write(&format!("d{}/report-{i}.txt", i % 7), b"");
            t.write(&format!("d{}/other-{i}.dat", i % 5), b"");
        }
        let ix = Arc::new(built(&t.path(""), false));
        let f = Finder::start(Arc::clone(&ix), None).unwrap();
        let mut id = 0;
        for text in ["r", "re", "rep", "repo", "report-1", "report-12"] {
            id += 1;
            f.ask(id, Query::parse(text).unwrap());
            let a = wait(&f);
            assert_eq!(a.id, id);
            let full = ix
                .find(&Query::parse(text).unwrap(), None, None, &never)
                .unwrap();
            assert_eq!(a.total, full.total, "{text}");
            let want: Vec<PathBuf> = full.top.iter().map(|&i| ix.path(i as usize)).collect();
            let got: Vec<PathBuf> = a.rows.into_iter().map(|r| r.0).collect();
            assert!(got == want, "{text}: same rows in the same order");
        }
    }

    #[test]
    fn only_the_best_rows_come_back_with_the_total() {
        let t = TestDir::new();
        for d in 0..3 {
            for i in 0..400 {
                t.write(&format!("d{d}/n{i}.dat"), b"");
            }
        }
        let ix = built(&t.path(""), false);
        let found = ix
            .find(&Query::parse("*.dat").unwrap(), None, None, &never)
            .unwrap();
        assert_eq!((found.total, found.top.len()), (1200, TOP));
        // Shortest names first.
        assert!(ix.name(found.top[0] as usize).len() <= ix.name(found.top[TOP - 1] as usize).len());
        // A stop at once: no answer.
        assert!(
            ix.find(&Query::parse("n").unwrap(), None, None, &|| true)
                .is_none()
        );
    }

    #[test]
    fn the_budget_stops_the_index_and_cancel_stops_it_early() {
        let t = TestDir::new();
        for d in 0..20 {
            for f in 0..200 {
                t.write(&format!("d{d}/f{f}.dat"), b"");
            }
        }
        let names = Arc::new(AtomicUsize::new(0));
        let ix = Index::build_within(&t.path(""), false, Arc::default(), names, 10_000).unwrap();
        assert!(ix.full);
        assert!(
            ix.len() < 4020 && ix.bytes() < 30_000,
            "{} {}",
            ix.len(),
            ix.bytes()
        );
        let cancel = Arc::new(AtomicBool::new(true));
        let started = Instant::now();
        let r = Index::build(&t.path(""), false, cancel, Arc::default());
        assert!(r.is_err() && started.elapsed() < Duration::from_millis(100));
        // In the background: dropping the build stops it.
        let b = Build::start(t.path(""), false).unwrap();
        drop(b);
    }

    #[test]
    fn a_change_logged_by_this_program_makes_the_index_stale() {
        let t = TestDir::new();
        t.write("a.txt", b"");
        let ix = built(&t.path(""), false);
        assert!(ix.age() < MAX_AGE);
        let log = crate::core::log::Log::open(&t.path("log"), false).unwrap();
        let _ = log
            .plan_edit(
                crate::core::log::Edit::Rename,
                &t.path("a.txt"),
                Some(&t.path("b.txt")),
            )
            .unwrap();
        assert!(ix.stale());
    }

    #[test]
    fn a_folder_that_cannot_be_opened_is_an_error() {
        let t = TestDir::new();
        t.write("file", b"");
        assert!(Index::build(&t.path("file"), false, Arc::default(), Arc::default()).is_err());
        assert!(Index::build(&t.path("none"), false, Arc::default(), Arc::default()).is_err());
    }
}

#[cfg(test)]
mod bench {
    //! `F14_ROOT=<dir> cargo test --release f14_index_bench -- --ignored
    //! --nocapture`: build time, data, and per key times (typed letter by
    //! letter, every key a new query) on a real tree.
    use super::*;

    fn pct(v: &mut [f64], p: f64) -> f64 {
        v.sort_by(f64::total_cmp);
        v[((v.len() as f64 - 1.0) * p).round() as usize]
    }

    #[test]
    #[ignore = "a benchmark: needs F14_ROOT"]
    fn f14_index_bench() {
        let root = PathBuf::from(std::env::var("F14_ROOT").unwrap());
        let reps: usize = std::env::var("F14_REPS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30);
        let t = Instant::now();
        let ix = Arc::new(Index::build(&root, false, Arc::default(), Arc::default()).unwrap());
        println!(
            "names {} build {:.0} ms data {:.1} MB full {} unreadable {}",
            ix.len(),
            t.elapsed().as_secs_f64() * 1000.0,
            ix.bytes() as f64 / 1e6,
            ix.full,
            ix.unreadable
        );
        let f = Finder::start(Arc::clone(&ix), None).unwrap();
        let mut id = 0;
        for word in [
            "report", "rprt", "zzqx", "e", ".pdf", "Report", "café", "*.pdf",
        ] {
            let (mut per_key, mut first) = (Vec::new(), Vec::new());
            let mut last = 0;
            let n = word.chars().count();
            for _ in 0..reps {
                for end in 1..=n {
                    let q: String = word.chars().take(end).collect();
                    id += 1;
                    let t = Instant::now();
                    f.ask(id, Query::parse(&q).unwrap());
                    let a = loop {
                        if let Some(a) = f.answer() {
                            break a;
                        }
                        std::hint::spin_loop();
                    };
                    let ms = t.elapsed().as_secs_f64() * 1000.0;
                    per_key.push(ms);
                    if end == 1 {
                        first.push(ms);
                    }
                    last = a.total;
                }
                // A new word starts from nothing.
                id += 1;
                f.ask(id, Query::parse("\u{1}").unwrap());
                let _ = loop {
                    if let Some(a) = f.answer() {
                        break a;
                    }
                };
            }
            println!(
                "{word:7} hits {last:8}  per key ms: median {:.2} p99 {:.2} max {:.2} | first key median {:.2}",
                pct(&mut per_key.clone(), 0.5),
                pct(&mut per_key.clone(), 0.99),
                pct(&mut per_key, 1.0),
                pct(&mut first, 0.5)
            );
        }
    }
}
