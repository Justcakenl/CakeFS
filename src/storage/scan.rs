//! Parallel directory scanner.
//!
//! One rayon task per directory. Each task lists its directory with
//! `getdents64` and stats every entry with `statx` relative to the directory
//! fd (no path lookups), then appends all entries to the shared tree in one
//! locked batch. Subdirectories are opened with `openat(O_NOFOLLOW)` from the
//! parent fd, so symlinks are never followed.

use std::cell::RefCell;
use std::collections::HashSet;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use rustix::fs::{
    AtFlags, CWD, FileType, Mode, OFlags, RawDir, Statx, StatxAttributes, StatxFlags, openat, statx,
};
use rustix::io::Errno;

use crate::core::mounts;
use crate::storage::tree::{Kind, NewNode, ROOT, Tree, flag};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Stay on the disk of the root: do not enter mounts of other devices or
    /// pseudo file systems. Unlike `du -x`, btrfs subvolumes of the same
    /// device are included (they are on the same disk).
    pub one_file_system: bool,
    /// Count file sizes (`st_size`) instead of allocated blocks.
    pub apparent_size: bool,
}

/// Live counters, readable while the scan runs.
#[derive(Debug, Default)]
pub struct Progress {
    pub items: AtomicU64,
    pub bytes: AtomicU64,
    pub errors: AtomicU64,
    /// Set to stop a running scan early.
    pub cancel: AtomicBool,
}

/// An opened scan root.
pub struct Root {
    fd: OwnedFd,
    path: PathBuf,
    size: u64,
    mtime: u32,
    same_fs: SameFs,
}

impl Root {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// An empty tree for this root, to pass to [`scan_into`].
    pub fn new_tree(&self) -> Tree {
        Tree::new(self.path.as_os_str().as_bytes(), self.size, self.mtime)
    }
}

/// Which entries count as "the same file system" for `-x`.
#[derive(Debug)]
pub(crate) enum SameFs {
    /// No `-x`: everything.
    Any,
    /// Fallback without mount information: same `st_dev` (like `du -x`).
    Dev(u64),
    /// Mount roots are allowed only if they are one of these mount ids.
    Mounts(HashSet<u64>),
}

const STATX_MASK: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::INO)
    .union(StatxFlags::NLINK)
    .union(StatxFlags::SIZE)
    .union(StatxFlags::BLOCKS)
    .union(StatxFlags::MTIME)
    .union(StatxFlags::MNT_ID);

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Open the directory to scan. An explicitly given root path may be a symlink.
pub fn open_root(path: &Path, opts: &Options) -> io::Result<Root> {
    let path = std::fs::canonicalize(path)?;
    let fd = openat(CWD, &path, DIR_FLAGS, Mode::empty())?;
    let st = statx(&fd, c"", AtFlags::EMPTY_PATH, STATX_MASK)?;
    let same_fs = if opts.one_file_system {
        same_fs_filter(&st)
    } else {
        SameFs::Any
    };
    Ok(Root {
        fd,
        path,
        size: entry_size(&st, opts),
        mtime: mtime(&st),
        same_fs,
    })
}

/// Allowed mounts for `-x`: every mount of the root's block device (btrfs
/// subvolumes share it). Falls back to comparing `st_dev`.
pub(crate) fn same_fs_filter(root: &Statx) -> SameFs {
    let has_mnt_id = StatxFlags::from_bits_retain(root.stx_mask).contains(StatxFlags::MNT_ID);
    let has_mount_root = root
        .stx_attributes_mask
        .contains(StatxAttributes::MOUNT_ROOT);
    if has_mnt_id
        && has_mount_root
        && let Ok(all) = mounts::read_mounts()
        && let Some(mine) = all.iter().find(|m| m.id == root.stx_mnt_id)
    {
        let ids = if mine.source.starts_with("/dev/") {
            all.iter()
                .filter(|m| m.source == mine.source)
                .map(|m| m.id)
                .collect()
        } else {
            HashSet::from([mine.id])
        };
        return SameFs::Mounts(ids);
    }
    SameFs::Dev(dev(root))
}

impl SameFs {
    /// `st` (an entry below the root, statted with `MNT_ID`) is on another
    /// file system: not entered.
    pub(crate) fn excludes(&self, st: &Statx) -> bool {
        match self {
            SameFs::Any => false,
            SameFs::Dev(root_dev) => dev(st) != *root_dev,
            SameFs::Mounts(ids) => {
                st.stx_attributes.contains(StatxAttributes::MOUNT_ROOT)
                    && !ids.contains(&st.stx_mnt_id)
            }
        }
    }
}

/// Scan the whole tree below `root` and return it.
pub fn scan(root: Root, opts: &Options, progress: &Progress) -> Tree {
    let tree = Mutex::new(root.new_tree());
    scan_into(root, opts, progress, &tree);
    tree.into_inner().unwrap_or_else(PoisonError::into_inner)
}

/// Scan below `root` into `tree` (made by [`Root::new_tree`]). The tree is
/// locked only briefly per directory, so it can be read while this runs.
/// Never fails: unreadable entries are flagged with [`flag::ERROR`] and
/// counted in `progress.errors`.
pub fn scan_into(root: Root, opts: &Options, progress: &Progress, tree: &Mutex<Tree>) {
    raise_fd_limit();
    let shared = Shared {
        tree,
        links: Mutex::new(HashSet::new()),
        opts,
        same_fs: root.same_fs,
        progress,
    };
    let fd = Arc::new(root.fd);
    rayon::scope(|s| scan_dir(s, &shared, fd, ROOT));
}

struct Shared<'a> {
    tree: &'a Mutex<Tree>,
    /// (dev, ino) of multiply linked files that were already counted.
    links: Mutex<HashSet<(u64, u64)>>,
    opts: &'a Options,
    same_fs: SameFs,
    progress: &'a Progress,
}

impl Shared<'_> {
    fn tree(&self) -> std::sync::MutexGuard<'_, Tree> {
        self.tree.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn error(&self) {
        self.progress.errors.fetch_add(1, Relaxed);
    }

    /// Turn a stat result into a node; the bool says whether to descend.
    fn classify(&self, st: &Statx) -> (NewNode, bool) {
        let kind = match FileType::from_raw_mode(st.stx_mode.into()) {
            FileType::RegularFile => Kind::File,
            FileType::Directory => Kind::Dir,
            FileType::Symlink => Kind::Symlink,
            _ => Kind::Other,
        };
        let mut node = NewNode {
            size: entry_size(st, self.opts),
            mtime: mtime(st),
            kind,
            flags: 0,
        };
        let dev = dev(st);
        if self.same_fs.excludes(st) {
            node.size = 0;
            node.flags |= flag::OTHER_FS;
            return (node, false);
        }
        if kind != Kind::Dir && st.stx_nlink > 1 {
            let first_seen = self
                .links
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert((dev, st.stx_ino));
            if !first_seen {
                node.size = 0;
                node.flags |= flag::HARDLINK_DUP;
            }
        }
        (node, kind == Kind::Dir)
    }
}

/// Per-thread buffers, reused for every directory.
#[derive(Default)]
struct Scratch {
    dirents: Vec<u8>,
    nodes: Vec<NewNode>,
    names: Vec<u8>,
    name_ends: Vec<usize>,
    subdirs: Vec<usize>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch {
        dirents: Vec::with_capacity(32 * 1024),
        ..Scratch::default()
    });
}

fn scan_dir<'s>(s: &rayon::Scope<'s>, sh: &'s Shared<'s>, fd: Arc<OwnedFd>, index: u32) {
    // `Scope::spawn` only queues work, so the borrow is never re-entered.
    SCRATCH.with_borrow_mut(|sc| scan_dir_with(s, sh, fd, index, sc));
}

fn scan_dir_with<'s>(
    s: &rayon::Scope<'s>,
    sh: &'s Shared<'s>,
    fd: Arc<OwnedFd>,
    index: u32,
    sc: &mut Scratch,
) {
    if sh.progress.cancel.load(Relaxed) {
        return;
    }
    sc.nodes.clear();
    sc.names.clear();
    sc.name_ends.clear();
    sc.subdirs.clear();

    let mut list_failed = false;
    let mut dir = RawDir::new(&*fd, sc.dirents.spare_capacity_mut());
    while let Some(entry) = dir.next() {
        let Ok(entry) = entry else {
            list_failed = true;
            break;
        };
        let name = entry.file_name();
        let name_bytes = name.to_bytes();
        if name_bytes == b"." || name_bytes == b".." {
            continue;
        }
        let (node, descend) = match statx(
            &*fd,
            name,
            AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
            STATX_MASK,
        ) {
            Ok(st) => sh.classify(&st),
            // Deleted while we were scanning: not an error.
            Err(Errno::NOENT) => continue,
            Err(_) => {
                sh.error();
                let node = NewNode {
                    size: 0,
                    mtime: 0,
                    kind: Kind::Other,
                    flags: flag::ERROR,
                };
                (node, false)
            }
        };
        if descend {
            sc.subdirs.push(sc.nodes.len());
        }
        sc.nodes.push(node);
        sc.names.extend_from_slice(name_bytes);
        sc.name_ends.push(sc.names.len());
    }
    if list_failed {
        sh.error();
    }

    let names = &sc.names;
    let name_iter = sc.name_ends.iter().scan(0, |start, &end| {
        Some(&names[std::mem::replace(start, end)..end])
    });
    let first = {
        let mut tree = sh.tree();
        if list_failed {
            tree.node_mut(index).flags |= flag::ERROR;
        }
        tree.push_children(index, &sc.nodes, name_iter)
    };
    let bytes: u64 = sc.nodes.iter().map(|n| n.size).sum();
    sh.progress.items.fetch_add(sc.nodes.len() as u64, Relaxed);
    sh.progress.bytes.fetch_add(bytes, Relaxed);

    for &local in &sc.subdirs {
        let start = if local == 0 {
            0
        } else {
            sc.name_ends[local - 1]
        };
        let name: Box<[u8]> = sc.names[start..sc.name_ends[local]].into();
        let child_index = first + local as u32;
        let parent = Arc::clone(&fd);
        s.spawn(move |s| {
            let opened = openat(&*parent, &*name, DIR_FLAGS, Mode::empty());
            drop(parent);
            match opened {
                Ok(child) => scan_dir(s, sh, Arc::new(child), child_index),
                Err(_) => {
                    sh.error();
                    sh.tree().node_mut(child_index).flags |= flag::ERROR;
                }
            }
        });
    }
}

fn mtime(st: &Statx) -> u32 {
    st.stx_mtime.tv_sec.clamp(0, i64::from(u32::MAX)) as u32
}

fn dev(st: &Statx) -> u64 {
    (u64::from(st.stx_dev_major) << 32) | u64::from(st.stx_dev_minor)
}

/// Allocated bytes, or with `--apparent-size` the file length. Like GNU du,
/// the apparent size of directories and special files is 0.
fn entry_size(st: &Statx, opts: &Options) -> u64 {
    if !opts.apparent_size {
        return st.stx_blocks * 512;
    }
    match FileType::from_raw_mode(st.stx_mode.into()) {
        FileType::RegularFile | FileType::Symlink => st.stx_size,
        _ => 0,
    }
}

/// Queued directories keep their parent's fd open; lift the soft limit to
/// the hard limit so wide trees do not hit EMFILE.
pub(crate) fn raise_fd_limit() {
    use rustix::process::{Resource, getrlimit, setrlimit};
    let mut limit = getrlimit(Resource::Nofile);
    if limit.current != limit.maximum {
        limit.current = limit.maximum;
        let _ = setrlimit(Resource::Nofile, limit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::sync::atomic::AtomicUsize;

    /// Throwaway directory under `$TMPDIR`, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "cakefs-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            TempDir(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            // Restore permissions that tests removed, then clean up.
            for entry in fs::read_dir(&self.0).into_iter().flatten().flatten() {
                let _ = fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o755));
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, len: usize) {
        fs::write(path, vec![b'x'; len]).unwrap();
    }

    /// Independent reference: recursive walk with std, symlinks not
    /// followed, every inode counted once.
    fn reference(path: &Path, apparent: bool, seen: &mut HashSet<(u64, u64)>) -> u64 {
        let m = fs::symlink_metadata(path).unwrap();
        let mut total = 0;
        if seen.insert((m.dev(), m.ino())) {
            total += match (apparent, m.is_file() || m.is_symlink()) {
                (false, _) => m.blocks() * 512,
                (true, true) => m.size(),
                (true, false) => 0, // du: no apparent size for directories
            };
        }
        if m.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                total += reference(&entry.unwrap().path(), apparent, seen);
            }
        }
        total
    }

    fn run(path: &Path, opts: Options) -> (Tree, Progress) {
        let progress = Progress::default();
        let tree = scan(open_root(path, &opts).unwrap(), &opts, &progress);
        (tree, progress)
    }

    fn child(tree: &Tree, parent: u32, name: &str) -> u32 {
        tree.children(parent)
            .find(|&i| tree.name(i) == name.as_bytes())
            .unwrap_or_else(|| panic!("no child {name}"))
    }

    fn sample_tree() -> TempDir {
        let t = TempDir::new();
        let p = &t.0;
        fs::create_dir_all(p.join("a/b/c")).unwrap();
        fs::create_dir(p.join("empty")).unwrap();
        write(&p.join("top.bin"), 10_000);
        write(&p.join("a/one"), 1);
        write(&p.join("a/b/big"), 300_000);
        write(&p.join("a/b/c/small"), 123);
        for i in 0..50 {
            write(&p.join(format!("a/f{i}")), i * 100);
        }
        t
    }

    #[test]
    fn totals_match_reference() {
        let t = sample_tree();
        for apparent in [false, true] {
            let opts = Options {
                apparent_size: apparent,
                ..Options::default()
            };
            let (tree, progress) = run(&t.0, opts);
            let expected = reference(&t.0, apparent, &mut HashSet::new());
            assert_eq!({ tree.node(ROOT).size }, expected, "apparent={apparent}");
            assert_eq!({ tree.node(ROOT).items }, 58); // 4 dirs + 54 files
            assert_eq!(progress.items.load(Relaxed), 58);
            assert_eq!(progress.errors.load(Relaxed), 0);
            let a = child(&tree, ROOT, "a");
            assert_eq!({ tree.node(a).kind }, Kind::Dir);
            assert_eq!(
                { tree.node(a).size },
                reference(&t.0.join("a"), apparent, &mut HashSet::new())
            );
            assert_eq!(
                { tree.node(child(&tree, ROOT, "top.bin")).kind },
                Kind::File
            );
        }
    }

    #[test]
    fn hardlinks_counted_once() {
        let t = TempDir::new();
        write(&t.0.join("orig"), 50_000);
        fs::hard_link(t.0.join("orig"), t.0.join("link")).unwrap();
        let opts = Options {
            apparent_size: true,
            ..Options::default()
        };
        let (tree, _) = run(&t.0, opts);
        assert_eq!({ tree.node(ROOT).size }, 50_000);
        let dups = tree
            .children(ROOT)
            .filter(|&i| tree.node(i).flags & flag::HARDLINK_DUP != 0)
            .count();
        assert_eq!(dups, 1);
    }

    #[test]
    fn symlinks_are_not_followed() {
        let t = TempDir::new();
        let target = TempDir::new();
        write(&target.0.join("huge"), 1_000_000);
        symlink(&target.0, t.0.join("dirlink")).unwrap();
        symlink(target.0.join("huge"), t.0.join("filelink")).unwrap();
        let opts = Options {
            apparent_size: true,
            ..Options::default()
        };
        let (tree, _) = run(&t.0, opts);
        for name in ["dirlink", "filelink"] {
            let i = child(&tree, ROOT, name);
            assert_eq!({ tree.node(i).kind }, Kind::Symlink);
            assert_eq!({ tree.node(i).child_count }, 0);
            let link_len = fs::symlink_metadata(t.0.join(name)).unwrap().size();
            assert_eq!({ tree.node(i).size }, link_len);
        }
        assert!({ tree.node(ROOT).size } < 1_000_000);
    }

    #[test]
    fn unreadable_dir_is_flagged_not_fatal() {
        if rustix::process::geteuid().is_root() {
            return; // root can read everything
        }
        let t = TempDir::new();
        fs::create_dir(t.0.join("locked")).unwrap();
        write(&t.0.join("locked/secret"), 100);
        write(&t.0.join("ok"), 100);
        fs::set_permissions(t.0.join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
        let (tree, progress) = run(&t.0, Options::default());
        let locked = child(&tree, ROOT, "locked");
        assert_ne!({ tree.node(locked).flags } & flag::ERROR, 0);
        assert_eq!({ tree.node(locked).child_count }, 0);
        assert_eq!(progress.errors.load(Relaxed), 1);
        assert_eq!({ tree.node(ROOT).items }, 2);
    }

    #[test]
    fn one_file_system_same_fs_is_unchanged() {
        let t = sample_tree();
        let (all, _) = run(&t.0, Options::default());
        let opts = Options {
            one_file_system: true,
            ..Options::default()
        };
        let (same, _) = run(&t.0, opts);
        assert_eq!({ all.node(ROOT).size }, { same.node(ROOT).size });
        assert_eq!({ all.node(ROOT).items }, { same.node(ROOT).items });
    }

    #[test]
    fn cancelled_scan_stops_early() {
        let t = sample_tree();
        let opts = Options::default();
        let root = open_root(&t.0, &opts).unwrap();
        let tree = Mutex::new(root.new_tree());
        let progress = Progress::default();
        progress.cancel.store(true, Relaxed);
        scan_into(root, &opts, &progress, &tree);
        assert_eq!({ tree.lock().unwrap().node(ROOT).items }, 0);
    }

    #[test]
    fn root_must_be_a_directory() {
        let t = TempDir::new();
        write(&t.0.join("file"), 1);
        assert!(open_root(&t.0.join("file"), &Options::default()).is_err());
        assert!(open_root(&t.0.join("missing"), &Options::default()).is_err());
    }
}
