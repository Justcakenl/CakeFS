//! Scan history (`history = on`): after a full scan, for every folder of it
//! a hash of its path with its size and item count, in
//! `$XDG_CACHE_HOME/cakefs/history` (else `~/.cache/...`); `n`
//! shows where the scan shown grew since an earlier one.
//!
//! No path or name is ever written: a path is kept as a 64-bit hash, keyed
//! with a random salt made with the file and kept in it. At most [`KEEP`]
//! scans per scanned folder and [`MAX_BYTES`] in all; the oldest go first.
//! The file is a real file of this user in a real folder of this user
//! (0700/0600, never through a link), written as a new temporary file,
//! `fsync`ed and renamed over the old one. A broken or newer file is never
//! trusted: a new history is started (and said so).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use rustix::fs::{
    AtFlags, CWD, FileType, Mode, OFlags, fsync, mkdirat, openat, renameat, statx, unlinkat,
};
use rustix::io::Errno;

use crate::core::fsops::{self, NOFOLLOW, STAT_MASK};
use crate::storage::tree::{Kind, NO_PARENT, ROOT, Tree, flag};

/// Scans kept per scanned folder.
pub const KEEP: usize = 5;
/// The most the history file may hold.
pub const MAX_BYTES: usize = 20 << 20;
const MAGIC: &[u8; 8] = b"SMHIST\0\0";
const VERSION: u32 = 1;
const FOLDER: &str = "cakefs";
const FILE: &str = "history";
/// Bytes per folder: hash, size, items.
const ENTRY: usize = 20;
/// The rows of a comparison.
pub const ROWS: usize = 50;

/// One scan: per folder (sorted by hash) its hash, size and item count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Seconds since 1970 when the scan ended.
    pub when: u64,
    /// [`Options`](crate::storage::scan::Options) bits: 1 apparent size,
    /// 2 one file system. Scans are only compared with the same options.
    pub opts: u8,
    pub dirs: Vec<(u64, u64, u32)>,
}

impl Snapshot {
    fn bytes(&self) -> usize {
        8 + 1 + 4 + self.dirs.len() * ENTRY
    }

    fn get(&self, hash: u64) -> Option<(u64, u32)> {
        self.dirs
            .binary_search_by_key(&hash, |d| d.0)
            .ok()
            .map(|i| (self.dirs[i].1, self.dirs[i].2))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History {
    salt: [u8; 16],
    /// Per scanned folder (its hash): its scans, oldest first.
    roots: Vec<(u64, Vec<Snapshot>)>,
}

/// A keyed 64-bit hash of a path, built part by part (FNV-1a over the salt
/// and the path, then mixed): the same in every version of the program.
#[derive(Clone, Copy)]
struct Hasher(u64);

impl Hasher {
    fn new(salt: &[u8; 16]) -> Hasher {
        Hasher(0xcbf2_9ce4_8422_2325).add(salt)
    }

    fn add(mut self, bytes: &[u8]) -> Hasher {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self
    }

    fn finish(self) -> u64 {
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

impl History {
    fn new() -> std::io::Result<History> {
        let mut salt = [0; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut salt)?;
        Ok(History {
            salt,
            roots: Vec::new(),
        })
    }

    /// The hash of `path` with this history's salt.
    fn key(&self, path: &[u8]) -> u64 {
        Hasher::new(&self.salt).add(path).finish()
    }

    /// The scans of the folder at `root`, oldest first.
    pub fn scans(&self, root: &[u8]) -> &[Snapshot] {
        let key = self.key(root);
        self.roots
            .iter()
            .find(|r| r.0 == key)
            .map_or(&[], |r| r.1.as_slice())
    }

    /// A snapshot of `tree` (the folders not deleted), ended at `when`.
    pub fn snapshot(&self, tree: &Tree, opts: u8, when: u64) -> Snapshot {
        let mut dirs: Vec<(u64, u64, u32)> = folders(tree, &self.salt)
            .into_iter()
            .map(|f| (f.hash, f.size, f.items))
            .collect();
        dirs.sort_unstable_by_key(|d| d.0);
        Snapshot { when, opts, dirs }
    }

    /// Add `scan` of the folder at `root`; keep the newest [`KEEP`] of it
    /// and drop the oldest scans of any folder until it fits in
    /// [`MAX_BYTES`]. `false`: the scan alone is too big to keep.
    pub fn add(&mut self, root: &[u8], scan: Snapshot) -> bool {
        if 32 + 12 + scan.bytes() > MAX_BYTES {
            return false;
        }
        let key = self.key(root);
        let at = match self.roots.iter().position(|r| r.0 == key) {
            Some(i) => i,
            None => {
                self.roots.push((key, Vec::new()));
                self.roots.len() - 1
            }
        };
        let scans = &mut self.roots[at].1;
        scans.push(scan);
        let over = scans.len().saturating_sub(KEEP);
        scans.drain(..over);
        while self.bytes() > MAX_BYTES {
            // The oldest scan of all, never the one just added.
            let oldest = self
                .roots
                .iter()
                .enumerate()
                .filter(|(i, r)| !(r.1.len() == 1 && *i == at))
                .filter_map(|(i, r)| r.1.first().map(|s| (s.when, i)))
                .min();
            let Some((_, i)) = oldest else {
                break;
            };
            self.roots[i].1.remove(0);
        }
        self.roots.retain(|r| !r.1.is_empty());
        true
    }

    fn bytes(&self) -> usize {
        32 + self
            .roots
            .iter()
            .map(|r| 12 + r.1.iter().map(Snapshot::bytes).sum::<usize>())
            .sum::<usize>()
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.bytes());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&(self.roots.len() as u32).to_le_bytes());
        for (key, scans) in &self.roots {
            out.extend_from_slice(&key.to_le_bytes());
            out.extend_from_slice(&(scans.len() as u32).to_le_bytes());
            for s in scans {
                out.extend_from_slice(&s.when.to_le_bytes());
                out.push(s.opts);
                out.extend_from_slice(&(s.dirs.len() as u32).to_le_bytes());
                for (h, size, items) in &s.dirs {
                    out.extend_from_slice(&h.to_le_bytes());
                    out.extend_from_slice(&size.to_le_bytes());
                    out.extend_from_slice(&items.to_le_bytes());
                }
            }
        }
        out
    }

    fn decode(bytes: &[u8]) -> Result<History, &'static str> {
        const BROKEN: &str = "broken";
        let mut r = Reader { bytes, at: 0 };
        if r.take(8).ok_or(BROKEN)? != MAGIC {
            return Err(BROKEN);
        }
        let version = r.u32().ok_or(BROKEN)?;
        if version != VERSION {
            return Err(if version > VERSION {
                "from a newer version"
            } else {
                BROKEN
            });
        }
        let salt: [u8; 16] = r.take(16).ok_or(BROKEN)?.try_into().map_err(|_| BROKEN)?;
        let mut roots = Vec::new();
        for _ in 0..r.u32().ok_or(BROKEN)? {
            let key = r.u64().ok_or(BROKEN)?;
            let mut scans = Vec::new();
            for _ in 0..r.u32().ok_or(BROKEN)? {
                let when = r.u64().ok_or(BROKEN)?;
                let opts = r.take(1).ok_or(BROKEN)?[0];
                let n = r.u32().ok_or(BROKEN)? as usize;
                // Never more entries than bytes left.
                if n > r.left() / ENTRY {
                    return Err(BROKEN);
                }
                let mut dirs = Vec::with_capacity(n);
                for _ in 0..n {
                    let h = r.u64().ok_or(BROKEN)?;
                    let size = r.u64().ok_or(BROKEN)?;
                    let items = r.u32().ok_or(BROKEN)?;
                    dirs.push((h, size, items));
                }
                if !dirs.windows(2).all(|w| w[0].0 < w[1].0) {
                    return Err(BROKEN);
                }
                scans.push(Snapshot { when, opts, dirs });
            }
            roots.push((key, scans));
        }
        if r.left() != 0 {
            return Err(BROKEN);
        }
        Ok(History { salt, roots })
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn left(&self) -> usize {
        self.bytes.len() - self.at
    }

    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let part = self.bytes.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(part)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
}

/// A folder of a tree with the hash of its path.
struct Folder {
    node: u32,
    parent: u32,
    hash: u64,
    size: u64,
    items: u32,
}

/// Every folder of `tree` that is not deleted, the root first, a parent
/// before its children; the hash of each path is built from its parent's.
fn folders(tree: &Tree, salt: &[u8; 16]) -> Vec<Folder> {
    let root_name = tree.name(ROOT);
    let mut out = Vec::new();
    let mut todo = vec![(ROOT, Hasher::new(salt).add(root_name))];
    while let Some((n, h)) = todo.pop() {
        let node = tree.node(n);
        out.push(Folder {
            node: n,
            parent: node.parent,
            hash: h.finish(),
            size: node.size,
            items: node.items,
        });
        // "/" + name, except below a root that ends in "/" (like `/`).
        let sep: &[u8] = if n == ROOT && root_name.ends_with(b"/") {
            b""
        } else {
            b"/"
        };
        for c in tree.children(n) {
            let child = tree.node(c);
            if child.kind == Kind::Dir && child.flags & flag::DELETED == 0 {
                todo.push((c, h.add(sep).add(tree.name(c))));
            }
        }
    }
    out
}

/// The options of a scan as stored.
pub fn opts_bits(opts: crate::storage::scan::Options) -> u8 {
    u8::from(opts.apparent_size) | (u8::from(opts.one_file_system) << 1)
}

/// Where the history lives: `$XDG_CACHE_HOME/cakefs` (if
/// absolute) or `~/.cache/cakefs`.
pub fn default_dir(
    xdg: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let base = match xdg.map(PathBuf::from) {
        Some(x) if x.is_absolute() => x,
        _ => PathBuf::from(home.filter(|h| !h.is_empty())?).join(".cache"),
    };
    Some(base.join(FOLDER))
}

/// The history folder `dir` opened, if it is a real folder of this user;
/// `create`: make it (0700) first if it is missing.
fn open_folder(dir: &Path, create: bool) -> Result<Option<OwnedFd>, String> {
    let (base, name) = fsops::split(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if create {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(base)
            .map_err(|e| format!("{}: {e}", base.display()))?;
    }
    let base = match openat(
        CWD,
        base,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) if !create => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", base.display())),
    };
    if create {
        match mkdirat(&base, name, Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(e) => return Err(format!("the cache folder: {e}")),
        }
    }
    let st = match statx(&base, name, NOFOLLOW, STAT_MASK) {
        Ok(st) => st,
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(format!("the cache folder: {e}")),
    };
    if FileType::from_raw_mode(st.stx_mode.into()) != FileType::Directory {
        return Err("the cache folder is not a folder (or is a link)".to_owned());
    }
    if st.stx_uid != rustix::process::getuid().as_raw() {
        return Err("the cache folder belongs to another user".to_owned());
    }
    fsops::open_same_dir(&base, name, &st).map(Some)
}

/// Read the history in `dir`. `Ok(None)`: there is none yet. `Err`: it
/// cannot be used (broken, newer, not a file of this user, too big).
pub fn load(dir: &Path) -> Result<Option<History>, String> {
    let Some(folder) = open_folder(dir, false)? else {
        return Ok(None);
    };
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match openat(&folder, FILE, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(format!("the scan history: {e}")),
    };
    let st = statx(&fd, "", AtFlags::EMPTY_PATH, STAT_MASK)
        .map_err(|e| format!("the scan history: {e}"))?;
    if FileType::from_raw_mode(st.stx_mode.into()) != FileType::RegularFile
        || st.stx_uid != rustix::process::getuid().as_raw()
    {
        return Err("the scan history is not a file of this user".to_owned());
    }
    let mut bytes = Vec::new();
    std::fs::File::from(fd)
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("the scan history: {e}"))?;
    if bytes.len() > MAX_BYTES {
        return Err("the scan history is too big".to_owned());
    }
    History::decode(&bytes)
        .map(Some)
        .map_err(|why| format!("the scan history is {why}"))
}

/// Write `h` as the history in `dir` (folder 0700, file 0600): a new
/// temporary file, `fsync`, renamed over the old one, then the folder
/// `fsync`ed.
fn save(dir: &Path, h: &History) -> Result<(), String> {
    let folder =
        open_folder(dir, true)?.ok_or_else(|| "the cache folder disappeared".to_owned())?;
    let tmp = format!(
        ".{FILE}.tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    );
    let flags = OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = openat(&folder, tmp.as_str(), flags, Mode::from_raw_mode(0o600))
        .map_err(|e| format!("cannot write the scan history: {e}"))?;
    let gone = |why: String| {
        let _ = unlinkat(&folder, tmp.as_str(), AtFlags::empty());
        why
    };
    let mut f = std::fs::File::from(fd);
    f.write_all(&h.encode())
        .and_then(|()| f.sync_all())
        .map_err(|e| gone(format!("cannot write the scan history: {e}")))?;
    drop(f);
    renameat(&folder, tmp.as_str(), &folder, FILE)
        .map_err(|e| gone(format!("cannot replace the scan history: {e}")))?;
    fsync(&folder).map_err(|e| format!("the cache folder: {e}"))
}

/// Remember the scan `tree` (ended at `when`, scanned with `opts`) in the
/// history in `dir`. Returns a line to show, if there is something to say
/// (a new history was started, or it could not be written).
pub fn record(dir: &Path, tree: &std::sync::Mutex<Tree>, opts: u8, when: u64) -> Option<String> {
    let (mut h, note) = match load(dir) {
        Ok(Some(h)) => (h, None),
        Ok(None) => match History::new() {
            Ok(h) => (h, None),
            Err(e) => return Some(format!("Scan history not kept: {e}")),
        },
        Err(why) => match History::new() {
            Ok(h) => (
                h,
                Some(format!("Scan history: {why}; a new one was started.")),
            ),
            Err(e) => return Some(format!("Scan history not kept: {e}")),
        },
    };
    let (root, scan) = {
        let t = tree
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (t.name(ROOT).to_vec(), h.snapshot(&t, opts, when))
    };
    if !h.add(&root, scan) {
        return Some("Scan history: too many folders to keep (over 20 MB).".to_owned());
    }
    match save(dir, &h) {
        Ok(()) => note,
        Err(e) => Some(format!("Scan history not kept: {e}")),
    }
}

/// A folder that grew (or is new), with the path to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grown {
    pub node: u32,
    /// Bytes more than in the earlier scan (all of it when new).
    pub growth: u64,
    pub new: bool,
    pub path: Vec<u8>,
}

/// The scan shown compared with one earlier scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compared {
    /// When the earlier scan ended.
    pub when: u64,
    /// The total then and now.
    pub before: u64,
    pub after: u64,
    /// Where it grew most, biggest first (see [`compare`]).
    pub rows: Vec<Grown>,
}

/// Compare `tree` with every earlier scan of the same folder (same
/// options), newest first; the scan made of `tree` itself (`own`, when it
/// was recorded) is left out. The tree is locked only to read its
/// folders and, at the end, the paths of the rows.
pub fn compare(
    h: &History,
    tree: &std::sync::Mutex<Tree>,
    opts: u8,
    own: Option<u64>,
) -> Vec<Compared> {
    let lock = || {
        tree.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let (root, now) = {
        let t = lock();
        (t.name(ROOT).to_vec(), folders(&t, &h.salt))
    };
    let index: HashMap<u32, usize> = now.iter().enumerate().map(|(i, f)| (f.node, i)).collect();
    let mut out: Vec<Compared> = h
        .scans(&root)
        .iter()
        .rev()
        .filter(|s| s.opts == opts && Some(s.when) != own)
        .map(|s| Compared {
            when: s.when,
            before: s.get(now[0].hash).map_or(0, |o| o.0),
            after: now[0].size,
            rows: grown(&now, &index, s),
        })
        .collect();
    let t = lock();
    for c in &mut out {
        for r in &mut c.rows {
            r.path = t.path(r.node);
        }
    }
    out
}

/// The folders that grew where the growth is: a new folder only when the
/// folder it is in is not new; a folder that was there before is left out
/// when one folder in it holds at least half of its growth (that one tells
/// more). Biggest first, at most [`ROWS`].
fn grown(now: &[Folder], index: &HashMap<u32, usize>, then: &Snapshot) -> Vec<Grown> {
    let growth: Vec<(u64, bool)> = now
        .iter()
        .map(|f| match then.get(f.hash) {
            Some((size, _)) => (f.size.saturating_sub(size), false),
            None => (f.size, true),
        })
        .collect();
    let mut most_in = vec![0u64; now.len()];
    for (i, f) in now.iter().enumerate() {
        if f.parent != NO_PARENT
            && let Some(&p) = index.get(&f.parent)
        {
            most_in[p] = most_in[p].max(growth[i].0);
        }
    }
    let mut rows: Vec<Grown> = now
        .iter()
        .enumerate()
        .filter(|&(i, f)| {
            let (size, new) = growth[i];
            if new {
                !index.get(&f.parent).is_some_and(|&p| growth[p].1)
            } else {
                size > 0 && most_in[i] < size.div_ceil(2)
            }
        })
        .map(|(i, f)| Grown {
            node: f.node,
            growth: growth[i].0,
            new: growth[i].1,
            path: Vec::new(),
        })
        .collect();
    rows.sort_unstable_by(|a, b| b.growth.cmp(&a.growth).then(a.node.cmp(&b.node)));
    rows.truncate(ROWS);
    rows
}

/// What `n` shows: the comparisons, worked out in the background.
pub struct Growth {
    pub compared: Vec<Compared>,
    /// Which comparison is shown (0: the newest earlier scan).
    pub at: usize,
    pub selected: usize,
    pub note: Option<String>,
    pending: Option<std::thread::JoinHandle<Result<Vec<Compared>, String>>>,
}

impl Growth {
    /// Start comparing `tree` with the history in `dir`.
    pub fn start(
        dir: PathBuf,
        tree: std::sync::Arc<std::sync::Mutex<Tree>>,
        opts: u8,
        own: Option<u64>,
    ) -> Growth {
        let pending = std::thread::spawn(move || match load(&dir) {
            Ok(Some(h)) => Ok(compare(&h, &tree, opts, own)),
            Ok(None) => Ok(Vec::new()),
            Err(why) => Err(format!("The {why}.")),
        });
        Growth {
            compared: Vec::new(),
            at: 0,
            selected: 0,
            note: None,
            pending: Some(pending),
        }
    }

    pub fn running(&self) -> bool {
        self.pending.is_some()
    }

    /// Take the result when it is there; true if something changed.
    pub fn poll(&mut self) -> bool {
        if !self
            .pending
            .as_ref()
            .is_some_and(std::thread::JoinHandle::is_finished)
        {
            return false;
        }
        match self.pending.take().map(std::thread::JoinHandle::join) {
            Some(Ok(Ok(c))) => self.compared = c,
            Some(Ok(Err(why))) => self.note = Some(why),
            _ => self.note = Some("The comparison failed.".to_owned()),
        }
        true
    }

    pub fn shown(&self) -> Option<&Compared> {
        self.compared.get(self.at)
    }

    /// `←`/`→`: an older (`true`) or newer earlier scan.
    pub fn step(&mut self, older: bool) {
        let last = self.compared.len().saturating_sub(1);
        self.at = if older {
            (self.at + 1).min(last)
        } else {
            self.at.saturating_sub(1)
        };
        self.selected = 0;
    }

    pub fn move_by(&mut self, delta: isize) {
        let last = self.shown().map_or(0, |c| c.rows.len().saturating_sub(1));
        self.selected = self.selected.saturating_add_signed(delta).min(last);
    }

    pub fn selected_row(&self) -> Option<&Grown> {
        self.shown().and_then(|c| c.rows.get(self.selected))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::scan::{self, Options, Progress};
    use crate::testdir::TestDir;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;

    fn scanned(t: &TestDir, rel: &str) -> Mutex<Tree> {
        let opts = Options {
            apparent_size: true,
            ..Options::default()
        };
        let root = scan::open_root(&t.path(rel), &opts).unwrap();
        Mutex::new(scan::scan(root, &opts, &Progress::default()))
    }

    #[test]
    fn a_path_hash_is_built_from_its_parent_and_keyed_by_the_salt() {
        let t = TestDir::new();
        t.write("data/a/b/c.txt", b"x");
        let tree = scanned(&t, "data");
        let h = History::new().unwrap();
        let tree = tree.lock().unwrap();
        let all = folders(&tree, &h.salt);
        assert_eq!(all.len(), 3, "data, a, b");
        for f in &all {
            assert_eq!(f.hash, h.key(&tree.path(f.node)), "{:?}", tree.path(f.node));
        }
        // Another salt, other hashes; a root of `/` gets no double slash.
        let other = History::new().unwrap();
        assert_ne!(other.key(b"/data"), h.key(b"/data"));
        let mut slash = Tree::new(b"/", 0, 0);
        let new = crate::storage::tree::NewNode {
            size: 0,
            mtime: 0,
            kind: Kind::Dir,
            flags: 0,
        };
        let home = slash.push_children(ROOT, &[new], [&b"home"[..]]);
        let f = folders(&slash, &h.salt);
        assert!(
            f.iter()
                .any(|f| f.node == home && f.hash == h.key(b"/home"))
        );
    }

    #[test]
    fn the_file_holds_no_names_and_reads_back_and_bad_files_are_refused() {
        let t = TestDir::new();
        t.write("data/secret-project-name/plan.txt", &[1; 3000]);
        let tree = scanned(&t, "data");
        let dir = t.path("cache/cakefs");
        assert_eq!(record(&dir, &tree, 1, 100), None);
        let file = dir.join("history");
        let bytes = std::fs::read(&file).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            !text.contains("secret-project-name") && !text.contains("data"),
            "no names"
        );
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let h = load(&dir).unwrap().unwrap();
        let root = t.path("data");
        assert_eq!(h.scans(root.as_os_str().as_encoded_bytes()).len(), 1);
        assert_eq!(History::decode(&h.encode()).unwrap(), h);
        // Cut short, a byte changed, a newer version: refused, never a panic.
        assert_eq!(History::decode(&bytes[..bytes.len() - 1]), Err("broken"));
        assert_eq!(History::decode(b"junk"), Err("broken"));
        let mut newer = bytes.clone();
        newer[8] = 9;
        assert_eq!(History::decode(&newer), Err("from a newer version"));
        for i in (0..bytes.len()).step_by(7) {
            let mut b = bytes.clone();
            b[i] ^= 0xff;
            let _ = History::decode(&b);
        }
        // A broken file: a new history, said so.
        std::fs::write(&file, b"junk").unwrap();
        let note = record(&dir, &tree, 1, 200).unwrap();
        assert!(note.contains("broken; a new one was started"), "{note}");
        assert_eq!(load(&dir).unwrap().unwrap().roots.len(), 1);
    }

    #[test]
    fn the_cache_is_never_used_through_a_link() {
        let t = TestDir::new();
        t.write("data/a.txt", b"x");
        t.write("elsewhere/keep", b"x");
        std::os::unix::fs::symlink(t.path("elsewhere"), t.path("cache")).unwrap_or(());
        std::fs::create_dir(t.path("c2")).unwrap();
        std::os::unix::fs::symlink(t.path("elsewhere"), t.path("c2/cakefs")).unwrap();
        let tree = scanned(&t, "data");
        let note = record(&t.path("c2/cakefs"), &tree, 0, 1).unwrap();
        assert!(note.contains("not a folder (or is a link)"), "{note}");
        assert!(!t.path("elsewhere/history").exists());
        // A link as the file: not read.
        std::fs::create_dir_all(t.path("c3/cakefs")).unwrap();
        std::os::unix::fs::symlink(t.path("elsewhere/keep"), t.path("c3/cakefs/history")).unwrap();
        assert!(load(&t.path("c3/cakefs")).is_err());
    }

    #[test]
    fn at_most_five_scans_per_folder_and_the_oldest_go_first() {
        let mut h = History::new().unwrap();
        let scan = |when, n: u64| Snapshot {
            when,
            opts: 0,
            dirs: (0..n).map(|i| (i, i, 0)).collect(),
        };
        for when in 1..=7 {
            assert!(h.add(b"/a", scan(when, 10)));
        }
        let whens: Vec<u64> = h.scans(b"/a").iter().map(|s| s.when).collect();
        assert_eq!(whens, [3, 4, 5, 6, 7]);
        // Big scans: the total stays under the limit, the new one stays.
        let big = (MAX_BYTES / ENTRY / 3) as u64;
        assert!(h.add(b"/b", scan(10, big)));
        assert!(h.add(b"/c", scan(11, big)));
        assert!(h.add(b"/d", scan(12, big)));
        assert!(h.bytes() <= MAX_BYTES);
        assert_eq!(h.scans(b"/d").len(), 1);
        assert!(h.scans(b"/a").is_empty(), "the oldest went first");
        // Too big alone: not kept.
        assert!(!h.add(b"/e", scan(13, (MAX_BYTES / ENTRY) as u64)));
    }

    #[test]
    fn growth_is_shown_where_it_is() {
        let t = TestDir::new();
        t.write("data/a/big/old.bin", &[1; 10_000]);
        t.write("data/b/x.txt", &[1; 1_000]);
        let dir = t.path("cache/cakefs");
        let tree = scanned(&t, "data");
        record(&dir, &tree, 1, 100);
        // Later: a/big grows by 50 KB, c/deep/er is new (60 KB), b shrinks.
        t.write("data/a/big/new.bin", &[1; 50_000]);
        t.write("data/c/deep/er/n.bin", &[1; 60_000]);
        std::fs::remove_file(t.path("data/b/x.txt")).unwrap();
        let tree = scanned(&t, "data");
        record(&dir, &tree, 1, 200);
        let h = load(&dir).unwrap().unwrap();
        let c = compare(&h, &tree, 1, Some(200));
        assert_eq!(c.len(), 1, "its own scan is left out");
        assert_eq!(c[0].when, 100);
        let rows: Vec<(String, u64, bool)> = c[0]
            .rows
            .iter()
            .map(|r| {
                (
                    String::from_utf8_lossy(&r.path).into_owned(),
                    r.growth,
                    r.new,
                )
            })
            .collect();
        let rel = |p: &str| t.path(p).display().to_string();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!((rows[0].0.clone(), rows[0].2), (rel("data/c"), true));
        assert!(rows[0].1 >= 60_000);
        assert_eq!((rows[1].0.clone(), rows[1].2), (rel("data/a/big"), false));
        assert!((50_000..50_200).contains(&rows[1].1), "{}", rows[1].1);
        assert!(c[0].after > c[0].before);
        // Other options: not compared.
        assert!(compare(&h, &tree, 0, None).is_empty());
    }
}
