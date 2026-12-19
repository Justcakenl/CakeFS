//! Move and copy (`m` / `c`).
//!
//! Move on the same mount is a single `rename` that never replaces anything.
//! Otherwise the item is copied (reflink `FICLONE` where the file system can,
//! else `copy_file_range`, else plain 1 MiB read/write), every byte is
//! compared with the original, the new folders are synced to disk, and only
//! then - for a move - the original is deleted. A move also takes the owner
//! and the extended attributes along, or stops. Any error or Esc removes the
//! partial copy (only what this program created) and leaves the original
//! untouched. Symlinks are copied as links and never followed; other mounts,
//! subvolumes and special files inside the item stop the transfer. Hard
//! links inside a moved folder become separate files.

use std::ffi::{CStr, OsStr};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use rustix::fs::{
    AtFlags, FileType, Gid, Mode, OFlags, RenameFlags, Statx, StatxFlags, Timestamps, Uid,
    XattrFlags, chownat, copy_file_range, fchmod, fchown, fgetxattr, flistxattr, fsetxattr,
    fstatvfs, fsync, futimens, ioctl_ficlone, lgetxattr, llistxattr, lsetxattr, mkdirat, openat,
    readlinkat, renameat_with, statx, symlinkat,
};
use rustix::io::Errno;

use crate::core::delete::{Progress, phase, remove_at, remove_tree};
use crate::core::fsops::{self, DIR_FLAGS, FsId, NOFOLLOW, STAT_MASK};
use crate::core::log::Action;
use crate::core::names::only_case;
use crate::ui::format_size;

const MASK: StatxFlags = STAT_MASK
    .union(StatxFlags::SIZE)
    .union(StatxFlags::ATIME)
    .union(StatxFlags::MTIME)
    .union(StatxFlags::UID)
    .union(StatxFlags::GID);
const CHUNK: usize = 16 << 20;
const STOPPED: &str = "stopped";

/// Move or copy `src` (already checked) to `to`: the folder (already
/// checked) plus the name in it - the same name, or the "keep both" name.
/// Only this top level can get another name; nothing inside is renamed.
pub fn transfer(
    action: Action,
    src: &Path,
    to: &Path,
    cancel: &AtomicBool,
    p: &Progress,
) -> Result<(), String> {
    let (parent, name) = fsops::split(src).map_err(|e| e.to_string())?;
    let (dest_dir, to) = fsops::split(to).map_err(|e| format!("destination: {e}"))?;
    if dest_dir.starts_with(src) {
        return Err("the destination is inside the item itself".to_owned());
    }
    let spfd = fsops::open_dir_strict(parent).map_err(|e| format!("source folder: {e}"))?;
    let dfd = fsops::open_dir_strict(dest_dir).map_err(|e| format!("destination: {e}"))?;
    let st = statx(&spfd, name, NOFOLLOW, MASK).map_err(|e| e.to_string())?;
    match statx(&dfd, to, NOFOLLOW, MASK) {
        Err(Errno::NOENT) => {}
        // The item itself under another spelling (a folder that ignores
        // case): a rename that changes only the case of letters.
        Ok(there)
            if action == Action::Move
                && dest_dir == parent
                && same_inode(&there, &st)
                && only_case(name.as_bytes(), to.as_bytes()) =>
        {
            return recase(&spfd, name, to);
        }
        Ok(_) => {
            return Err("already exists in the destination; nothing was overwritten".to_owned());
        }
        Err(e) => return Err(format!("destination: {e}")),
    }
    if action == Action::Move {
        let dst = statx(&dfd, "", AtFlags::EMPTY_PATH, MASK).map_err(|e| e.to_string())?;
        if dst.stx_mnt_id == st.stx_mnt_id {
            match renameat_with(&spfd, name, &dfd, to, RenameFlags::NOREPLACE) {
                Ok(()) => return Ok(()),
                Err(Errno::XDEV) => {} // other subvolume: copy below
                Err(e) => return Err(format!("moving failed: {e}")),
            }
        }
    }

    let total = measure(&spfd, name, &st)?;
    p.bytes_total.fetch_add(total, Relaxed);
    let space = fstatvfs(&dfd).map_err(|e| e.to_string())?;
    let free = space.f_bavail.saturating_mul(space.f_frsize);
    if free < total {
        return Err(format!(
            "not enough space on the destination (needs {}, free {})",
            format_size(total),
            format_size(free)
        ));
    }
    let job = Job {
        strict: action == Action::Move,
        top: FsId::of(&st),
        cancel,
        p,
    };
    copy_verified(&job, &spfd, name, &dfd, to)?;
    if action == Action::Move {
        p.phase.store(phase::REMOVE, Relaxed);
        // The copy is complete and verified: finish removing the original
        // even after Esc, so it is never left half deleted.
        remove_tree(src, 0, &AtomicBool::new(false), p).map_err(|e| {
            format!(
                "the copy in {} is verified and complete, but the original was not fully removed: {e}",
                dest_dir.display()
            )
        })?;
    }
    Ok(())
}

fn same_inode(a: &rustix::fs::Statx, b: &rustix::fs::Statx) -> bool {
    (a.stx_dev_major, a.stx_dev_minor, a.stx_ino) == (b.stx_dev_major, b.stx_dev_minor, b.stx_ino)
}

/// Rename `name` to `to` in `dir` where both spell the same item (only the
/// case differs, on a folder that ignores case): a plain rename does
/// nothing there, so go through a temporary name. Both steps never
/// replace anything; if the second fails, the item gets its old name back.
fn recase(dir: &OwnedFd, name: &OsStr, to: &OsStr) -> Result<(), String> {
    let tmp = format!(".cakefs-rename-{}", std::process::id());
    renameat_with(dir, name, dir, tmp.as_str(), RenameFlags::NOREPLACE)
        .map_err(|e| format!("renaming failed: {e}; nothing was changed"))?;
    match renameat_with(dir, tmp.as_str(), dir, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        Err(e) => Err(
            match renameat_with(dir, tmp.as_str(), dir, name, RenameFlags::NOREPLACE) {
                Ok(()) => format!("renaming failed: {e}; nothing was changed"),
                Err(back) => format!("renaming failed: {e}; it is now called {tmp} ({back})"),
            },
        ),
    }
}

struct Job<'a> {
    /// A move: owner and extended attributes must come along, or stop.
    strict: bool,
    /// File system of the item; nothing from another one is copied.
    top: FsId,
    cancel: &'a AtomicBool,
    p: &'a Progress,
}

/// Copy, compare and sync to disk. On any failure remove the copy - but
/// only the item this function created itself - and report.
fn copy_verified(
    job: &Job,
    spfd: &OwnedFd,
    name: &OsStr,
    dfd: &OwnedFd,
    to: &OsStr,
) -> Result<(), String> {
    job.p.phase.store(phase::COPY, Relaxed);
    let mut created = None;
    let result = copy_entry(job, spfd, name, dfd, to, &mut created)
        .and_then(|()| {
            job.p.phase.store(phase::VERIFY, Relaxed);
            verify_entry(job, spfd, name, dfd, to)
        })
        // The new entry in the destination folder must be on disk before
        // the original may go.
        .and_then(|()| sync_dir(dfd, OsStr::new(".")).map_err(|e| err_at(name, e)));
    let Err(e) = result else {
        return Ok(());
    };
    let cleanup = match created {
        None => "nothing was created".to_owned(),
        Some(id) => {
            match remove_at(
                dfd,
                to,
                Some(id),
                0,
                &AtomicBool::new(false),
                &Progress::default(),
            ) {
                Ok(()) if e == STOPPED => "the partial copy was removed".to_owned(),
                Ok(()) => "the copy was removed".to_owned(),
                Err(c) => format!("the copy could not be removed ({c})"),
            }
        }
    };
    Err(format!("{e}; {cleanup}, the original is unchanged"))
}

/// Bytes to copy (file lengths), refusing what cannot be transferred.
fn measure(dir: &OwnedFd, name: &OsStr, st: &Statx) -> Result<u64, String> {
    match FileType::from_raw_mode(st.stx_mode.into()) {
        FileType::RegularFile => Ok(st.stx_size),
        FileType::Symlink => Ok(0),
        FileType::Directory => {
            let d = fsops::open_same_dir(dir, name, st)?;
            let mut sum = 0u64;
            for child in fsops::list_names(&d).map_err(|e| e.to_string())? {
                let cst = statx(&d, &child, NOFOLLOW, MASK).map_err(|e| e.to_string())?;
                sum += measure(&d, &child, &cst)?;
            }
            Ok(sum)
        }
        _ => Err(special(name)),
    }
}

fn special(name: &OsStr) -> String {
    format!(
        "{}: special file (fifo, socket or device) cannot be transferred",
        name.to_string_lossy()
    )
}

fn err_at(name: &OsStr, e: Errno) -> String {
    if e == Errno::NOSPC {
        format!("{}: the destination is full", name.to_string_lossy())
    } else {
        format!("{}: {e}", name.to_string_lossy())
    }
}

fn io_at(name: &OsStr, e: &std::io::Error) -> String {
    format!("{}: {e}", name.to_string_lossy())
}

/// `(inode, device)` of what was just created.
fn identity(st: &Statx) -> (u64, u64) {
    (st.stx_ino, fsops::dev(st))
}

/// Copy `name` in `src_dir` to `to` in `dst_dir`. `created` is set as soon
/// as the top item exists in the destination (only when this call made it:
/// `O_EXCL` / `mkdir` / `symlink` succeeded).
fn copy_entry(
    job: &Job,
    src_dir: &OwnedFd,
    name: &OsStr,
    dst_dir: &OwnedFd,
    to: &OsStr,
    created: &mut Option<(u64, u64)>,
) -> Result<(), String> {
    if job.cancel.load(Relaxed) {
        return Err(STOPPED.to_owned());
    }
    let e = |e| err_at(name, e);
    let st = statx(src_dir, name, NOFOLLOW, MASK).map_err(e)?;
    match FileType::from_raw_mode(st.stx_mode.into()) {
        FileType::Directory => {
            if fsops::is_mount_root(&st) || FsId::of(&st) != job.top {
                return Err(format!(
                    "{}: other disk or subvolume, cannot be transferred",
                    name.to_string_lossy()
                ));
            }
            mkdirat(dst_dir, to, Mode::from_raw_mode(0o700)).map_err(e)?;
            if created.is_none() {
                let made = statx(dst_dir, to, NOFOLLOW, MASK).map_err(e)?;
                *created = Some(identity(&made));
            }
            let d = openat(dst_dir, to, DIR_FLAGS, Mode::empty()).map_err(e)?;
            let s = fsops::open_same_dir(src_dir, name, &st)?;
            for child in fsops::list_names(&s).map_err(|x| io_at(name, &x))? {
                copy_entry(job, &s, &child, &d, &child, &mut Some((0, 0)))?;
            }
            finish(job, Node::Fd(&s), Node::Fd(&d), &st, name)?;
            sync_dir(&d, name).map_err(e)
        }
        FileType::RegularFile => copy_file(job, src_dir, name, dst_dir, to, &st, created),
        FileType::Symlink => {
            let target = readlinkat(src_dir, name, Vec::new()).map_err(e)?;
            symlinkat(target.as_c_str(), dst_dir, to).map_err(e)?;
            if created.is_none() {
                let made = statx(dst_dir, to, NOFOLLOW, MASK).map_err(e)?;
                *created = Some(identity(&made));
            }
            let (s, d) = (link_path(src_dir, name), link_path(dst_dir, to));
            if job.strict {
                inject("chown")
                    .and_then(|()| {
                        chownat(
                            dst_dir,
                            to,
                            owner(&st),
                            group(&st),
                            AtFlags::SYMLINK_NOFOLLOW,
                        )
                    })
                    .map_err(|e| owner_err(name, e))?;
            }
            copy_xattrs(job, Node::Link(&s), Node::Link(&d), name)
        }
        _ => Err(special(name)),
    }
}

fn copy_file(
    job: &Job,
    src_dir: &OwnedFd,
    name: &OsStr,
    dst_dir: &OwnedFd,
    to: &OsStr,
    st: &Statx,
    created: &mut Option<(u64, u64)>,
) -> Result<(), String> {
    let e = |e| err_at(name, e);
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let src = openat(src_dir, name, flags, Mode::empty()).map_err(e)?;
    if fstat(&src).map_err(e)?.stx_ino != st.stx_ino {
        return Err(format!("{}: changed while copying", name.to_string_lossy()));
    }
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dst = openat(dst_dir, to, flags, Mode::from_raw_mode(0o600)).map_err(e)?;
    if created.is_none() {
        *created = Some(identity(&fstat(&dst).map_err(e)?));
    }
    if st.stx_size > 0 && ioctl_ficlone(&dst, &src).is_ok() {
        job.p.bytes_done.fetch_add(st.stx_size, Relaxed);
    } else {
        let mut use_range = true;
        let mut buf = Vec::new();
        loop {
            if job.cancel.load(Relaxed) {
                return Err(STOPPED.to_owned());
            }
            let n = if use_range {
                match copy_file_range(&src, None, &dst, None, CHUNK) {
                    Ok(n) => n,
                    Err(Errno::XDEV | Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP) => {
                        use_range = false;
                        continue;
                    }
                    Err(err) => return Err(e(err)),
                }
            } else {
                buf.resize(1 << 20, 0);
                let n = rustix::io::read(&src, &mut buf).map_err(e)?;
                write_all(&dst, &buf[..n]).map_err(e)?;
                n
            };
            if n == 0 {
                break;
            }
            job.p.bytes_done.fetch_add(n as u64, Relaxed);
        }
    }
    finish(job, Node::Fd(&src), Node::Fd(&dst), st, name)?;
    fsync(&dst).map_err(e)
}

fn write_all(fd: &OwnedFd, mut data: &[u8]) -> Result<(), Errno> {
    while !data.is_empty() {
        let n = rustix::io::write(fd, data)?;
        data = &data[n..];
    }
    Ok(())
}

fn fstat(fd: &OwnedFd) -> Result<Statx, Errno> {
    statx(fd, "", AtFlags::EMPTY_PATH, MASK)
}

fn owner(st: &Statx) -> Option<Uid> {
    Some(Uid::from_raw(st.stx_uid))
}

fn group(st: &Statx) -> Option<Gid> {
    Some(Gid::from_raw(st.stx_gid))
}

fn owner_err(name: &OsStr, e: Errno) -> String {
    format!(
        "{}: owner cannot be kept ({e}); move stopped",
        name.to_string_lossy()
    )
}

/// A file or folder (open fd) or a symlink (path via /proc, never followed).
#[derive(Clone, Copy)]
enum Node<'a> {
    Fd(&'a OwnedFd),
    Link(&'a Path),
}

/// Path of a symlink for the `l*xattr` calls: its folder fd plus its name,
/// so no part of the real path is resolved again.
fn link_path(dir: &OwnedFd, name: &OsStr) -> PathBuf {
    Path::new(&format!("/proc/self/fd/{}", dir.as_raw_fd())).join(name)
}

/// Owner (move only), extended attributes, permission bits and times. The
/// order matters: `chown` clears setuid bits and capabilities, so it comes
/// first and `chmod` after the attributes.
fn finish(job: &Job, src: Node, dst: Node, st: &Statx, name: &OsStr) -> Result<(), String> {
    let Node::Fd(fd) = dst else {
        unreachable!("finish is for files and folders");
    };
    if job.strict {
        inject("chown")
            .and_then(|()| fchown(fd, owner(st), group(st)))
            .map_err(|e| owner_err(name, e))?;
    }
    copy_xattrs(job, src, dst, name)?;
    let e = |e| err_at(name, e);
    fchmod(fd, Mode::from_raw_mode(u32::from(st.stx_mode) & 0o7777)).map_err(e)?;
    let ts = |t: rustix::fs::StatxTimestamp| rustix::fs::Timespec {
        tv_sec: t.tv_sec,
        tv_nsec: t.tv_nsec.into(),
    };
    futimens(
        fd,
        &Timestamps {
            last_access: ts(st.stx_atime),
            last_modification: ts(st.stx_mtime),
        },
    )
    .map_err(e)
}

type Xattrs = Vec<(Vec<u8>, Vec<u8>)>;

/// All extended attributes (name, value), sorted by name.
fn xattrs(node: Node) -> Result<Xattrs, Errno> {
    let mut names = vec![0u8; 4096];
    let len = loop {
        let r = match node {
            Node::Fd(fd) => flistxattr(fd, &mut names[..]),
            Node::Link(p) => llistxattr(p, &mut names[..]),
        };
        match r {
            Ok(n) => break n,
            Err(Errno::RANGE) if names.len() < 1 << 20 => names.resize(names.len() * 4, 0),
            // No support on this file system = no attributes.
            Err(Errno::NOTSUP) => return Ok(Vec::new()),
            Err(e) => return Err(e),
        }
    };
    let mut out = Vec::new();
    for raw in names[..len].split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let key = CStr::from_bytes_with_nul(&[raw, b"\0"].concat())
            .map_err(|_| Errno::INVAL)?
            .to_owned();
        let mut value = vec![0u8; 256];
        loop {
            let r = match node {
                Node::Fd(fd) => fgetxattr(fd, key.as_c_str(), &mut value[..]),
                Node::Link(p) => lgetxattr(p, key.as_c_str(), &mut value[..]),
            };
            match r {
                Ok(n) => {
                    value.truncate(n);
                    out.push((raw.to_vec(), value));
                    break;
                }
                Err(Errno::RANGE) if value.len() < 1 << 20 => value.resize(value.len() * 4, 0),
                Err(Errno::NODATA) => break, // removed meanwhile
                Err(e) => return Err(e),
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Copy the extended attributes. A move must keep all of them (or stop);
/// a copy takes what the destination accepts.
fn copy_xattrs(job: &Job, src: Node, dst: Node, name: &OsStr) -> Result<(), String> {
    let fail = |e: Errno| {
        format!(
            "{}: extended attributes (xattrs) cannot be kept ({e}); move stopped",
            name.to_string_lossy()
        )
    };
    let list = match xattrs(src) {
        Ok(l) => l,
        Err(e) if job.strict => return Err(fail(e)),
        Err(_) => return Ok(()),
    };
    for (key, value) in list {
        let key = OsStr::from_bytes(&key);
        let r = inject("xattr").and_then(|()| match dst {
            Node::Fd(fd) => fsetxattr(fd, key, &value, XattrFlags::empty()),
            Node::Link(p) => lsetxattr(p, key, &value, XattrFlags::empty()),
        });
        if let Err(e) = r
            && job.strict
        {
            return Err(fail(e));
        }
    }
    Ok(())
}

/// `fsync` a folder so its new entries survive a power cut.
fn sync_dir(fd: &OwnedFd, _name: &OsStr) -> Result<(), Errno> {
    #[cfg(test)]
    tests::SYNCED.with(|s| s.borrow_mut().push(_name.to_os_string()));
    fsync(fd)
}

/// Test-only fault injection: `tests::FAULT` makes step `what` fail.
fn inject(_what: &str) -> Result<(), Errno> {
    #[cfg(test)]
    if tests::FAULT.with(|f| f.get()) == _what {
        return Err(Errno::PERM);
    }
    Ok(())
}

/// Compare the copy with the original: types, names, link targets, sizes,
/// every byte of every file, and for a move the extended attributes.
fn verify_entry(
    job: &Job,
    src_dir: &OwnedFd,
    name: &OsStr,
    dst_dir: &OwnedFd,
    to: &OsStr,
) -> Result<(), String> {
    if job.cancel.load(Relaxed) {
        return Err(STOPPED.to_owned());
    }
    let differs = |what: &str| format!("verification failed: {} {what}", name.to_string_lossy());
    let e = |e| err_at(name, e);
    let a = statx(src_dir, name, NOFOLLOW, MASK).map_err(e)?;
    let b = statx(dst_dir, to, NOFOLLOW, MASK).map_err(e)?;
    let kind = FileType::from_raw_mode(a.stx_mode.into());
    if kind != FileType::from_raw_mode(b.stx_mode.into()) {
        return Err(differs("is of another type"));
    }
    if job.strict && (a.stx_uid, a.stx_gid) != (b.stx_uid, b.stx_gid) {
        return Err(differs("has another owner"));
    }
    let same_xattrs = |sa: Node, sb: Node| -> Result<(), String> {
        if job.strict && xattrs(sa).map_err(e)? != xattrs(sb).map_err(e)? {
            return Err(differs("has other extended attributes (xattrs)"));
        }
        Ok(())
    };
    match kind {
        FileType::Directory => {
            let s = fsops::open_same_dir(src_dir, name, &a)?;
            let d = fsops::open_same_dir(dst_dir, to, &b)?;
            same_xattrs(Node::Fd(&s), Node::Fd(&d))?;
            let mut sa = fsops::list_names(&s).map_err(|x| io_at(name, &x))?;
            let mut sb = fsops::list_names(&d).map_err(|x| io_at(name, &x))?;
            sa.sort();
            sb.sort();
            if sa != sb {
                return Err(differs("has other content"));
            }
            for child in &sa {
                verify_entry(job, &s, child, &d, child)?;
            }
            Ok(())
        }
        FileType::Symlink => {
            let ta = readlinkat(src_dir, name, Vec::new()).map_err(e)?;
            let tb = readlinkat(dst_dir, to, Vec::new()).map_err(e)?;
            if ta != tb {
                return Err(differs("points somewhere else"));
            }
            same_xattrs(
                Node::Link(&link_path(src_dir, name)),
                Node::Link(&link_path(dst_dir, to)),
            )
        }
        _ => {
            if a.stx_size != b.stx_size {
                return Err(differs("has another size"));
            }
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let fa = openat(src_dir, name, flags, Mode::empty()).map_err(e)?;
            let fb = openat(dst_dir, to, flags, Mode::empty()).map_err(e)?;
            same_xattrs(Node::Fd(&fa), Node::Fd(&fb))?;
            let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
            loop {
                if job.cancel.load(Relaxed) {
                    return Err(STOPPED.to_owned());
                }
                let na = read_full(&fa, &mut ba).map_err(e)?;
                let nb = read_full(&fb, &mut bb).map_err(e)?;
                if na != nb || ba[..na] != bb[..nb] {
                    return Err(differs("has other content"));
                }
                if na == 0 {
                    return Ok(());
                }
                job.p.bytes_verified.fetch_add(na as u64, Relaxed);
            }
        }
    }
}

fn read_full(fd: &OwnedFd, buf: &mut [u8]) -> Result<usize, Errno> {
    let mut n = 0;
    while n < buf.len() {
        match rustix::io::read(fd, &mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::cell::{Cell, RefCell};
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::PathBuf;

    thread_local! {
        /// Step that should fail ("chown" / "xattr"), see `inject`.
        pub(super) static FAULT: Cell<&'static str> = const { Cell::new("") };
        /// Folders passed to `sync_dir`, in order.
        pub(super) static SYNCED: RefCell<Vec<OsString>> = const { RefCell::new(Vec::new()) };
    }

    fn sample(t: &TestDir) {
        t.write("src/item/a.txt", b"hello");
        t.write("src/item/sub/big.bin", &vec![7u8; 3 << 20]);
        t.write("src/outside.txt", b"keep");
        symlink(t.path("src/outside.txt"), t.path("src/item/link")).unwrap();
        fs::set_permissions(t.path("src/item/a.txt"), fs::Permissions::from_mode(0o640)).unwrap();
        fs::create_dir_all(t.path("dest")).unwrap();
    }

    /// Into the folder `dest`, keeping the name.
    fn go(action: Action, src: &Path, dest: &Path) -> Result<(), String> {
        transfer(
            action,
            src,
            &dest.join(src.file_name().unwrap()),
            &AtomicBool::new(false),
            &Progress::default(),
        )
    }

    fn assert_same_tree(a: &Path, b: &Path) {
        let ma = fs::symlink_metadata(a).unwrap();
        let mb = fs::symlink_metadata(b).unwrap();
        assert_eq!(ma.file_type(), mb.file_type(), "{}", b.display());
        if ma.is_symlink() {
            assert_eq!(fs::read_link(a).unwrap(), fs::read_link(b).unwrap());
        } else if ma.is_dir() {
            let names = |p: &Path| {
                let mut v: Vec<_> = fs::read_dir(p)
                    .unwrap()
                    .map(|e| e.unwrap().file_name())
                    .collect();
                v.sort();
                v
            };
            assert_eq!(names(a), names(b));
            for n in names(a) {
                assert_same_tree(&a.join(&n), &b.join(&n));
            }
        } else {
            assert_eq!(fs::read(a).unwrap(), fs::read(b).unwrap());
            assert_eq!(ma.mode() & 0o7777, mb.mode() & 0o7777);
            assert_eq!(ma.mtime(), mb.mtime());
        }
    }

    #[test]
    fn copy_keeps_original_and_matches() {
        let t = TestDir::new();
        sample(&t);
        let src = t.path("src/item");
        go(Action::Copy, t.checked(&src), &t.path("dest")).unwrap();
        assert_same_tree(&src, &t.path("dest/item"));
        assert!(
            fs::symlink_metadata(t.path("dest/item/link"))
                .unwrap()
                .is_symlink()
        );
    }

    #[test]
    fn move_on_same_disk_is_a_rename() {
        let t = TestDir::new();
        sample(&t);
        let ino = fs::metadata(t.path("src/item/a.txt")).unwrap().ino();
        go(
            Action::Move,
            t.checked(&t.path("src/item")),
            &t.path("dest"),
        )
        .unwrap();
        assert!(!t.path("src/item").exists());
        assert_eq!(fs::metadata(t.path("dest/item/a.txt")).unwrap().ino(), ino);
        assert_eq!(fs::read(t.path("src/outside.txt")).unwrap(), b"keep");
    }

    /// A second sandbox on another mount (/dev/shm is tmpfs), if there is one.
    fn other_disk(t: &TestDir) -> Option<(TestDir, PathBuf)> {
        let shm = Path::new("/dev/shm");
        let other = TestDir::new_in(shm)?;
        let dev = |p: &Path| fs::metadata(p).unwrap().dev();
        (dev(&other.path("")) != dev(&t.path(""))).then(|| {
            let d = other.path("dest");
            fs::create_dir(&d).unwrap();
            (other, d)
        })
    }

    #[test]
    fn move_to_other_disk_copies_verifies_then_deletes() {
        let t = TestDir::new();
        sample(&t);
        let Some((_other, dest)) = other_disk(&t) else {
            return; // no second file system available
        };
        let reference = t.path("ref");
        go(Action::Copy, t.checked(&t.path("src/item")), &t.path("")).ok();
        fs::rename(t.path("item"), &reference).unwrap();
        let p = Progress::default();
        transfer(
            Action::Move,
            t.checked(&t.path("src/item")),
            &dest.join("item"),
            &AtomicBool::new(false),
            &p,
        )
        .unwrap();
        assert!(!t.path("src/item").exists());
        assert_same_tree(&reference, &dest.join("item"));
        assert_eq!(p.bytes_total.load(Relaxed), 5 + (3 << 20));
        assert_eq!(p.bytes_verified.load(Relaxed), 5 + (3 << 20));
    }

    #[test]
    fn existing_name_is_never_overwritten() {
        let t = TestDir::new();
        sample(&t);
        t.write("dest/item", b"mine");
        let err = go(
            Action::Move,
            t.checked(&t.path("src/item")),
            &t.path("dest"),
        )
        .unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(fs::read(t.path("dest/item")).unwrap(), b"mine");
        assert!(t.path("src/item/a.txt").exists());
    }

    #[test]
    fn a_change_of_case_never_goes_over_a_hard_link() {
        // On a folder that keeps case, `C.txt` may be a hard link to
        // `c.txt`: the same inode, but another entry. The temp-name hop
        // must not replace it, and `c.txt` gets its name back.
        let t = TestDir::new();
        t.write("d/c.txt", b"c");
        fs::hard_link(t.path("d/c.txt"), t.path("d/C.txt")).unwrap();
        let err = transfer(
            Action::Move,
            t.checked(&t.path("d/c.txt")),
            t.checked(&t.path("d/C.txt")),
            &AtomicBool::new(false),
            &Progress::default(),
        )
        .unwrap_err();
        assert!(err.contains("nothing was changed"), "{err}");
        let mut names: Vec<_> = fs::read_dir(t.path("d"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["C.txt", "c.txt"]);
    }

    #[test]
    fn into_itself_is_refused() {
        let t = TestDir::new();
        sample(&t);
        let err = go(
            Action::Copy,
            t.checked(&t.path("src/item")),
            &t.path("src/item/sub"),
        )
        .unwrap_err();
        assert!(err.contains("inside the item itself"), "{err}");
        assert!(!t.path("src/item/sub/item").exists());
    }

    #[test]
    fn another_name_only_renames_the_top_and_cancel_leaves_nothing() {
        let t = TestDir::new();
        sample(&t);
        let src = t.checked(&t.path("src/item")).to_owned();
        let to = t.path("dest/item (2)");
        let none = AtomicBool::new(false);
        transfer(Action::Copy, &src, &to, &none, &Progress::default()).unwrap();
        // Same content and names inside; only the top got the new name.
        assert_same_tree(&src, &to);
        assert!(!t.path("dest/item").exists());
        // Cancelled before the first byte, under a new name: nothing stays.
        let err = transfer(
            Action::Copy,
            &src,
            &t.path("dest/other"),
            &AtomicBool::new(true),
            &Progress::default(),
        )
        .unwrap_err();
        assert!(err.starts_with("stopped"), "{err}");
        assert!(!t.path("dest/other").exists());
        // A move to another disk, cancelled: the original stays complete.
        if let Some((o, dest)) = other_disk(&t) {
            let err = transfer(
                Action::Move,
                &src,
                &dest.join("moved"),
                &AtomicBool::new(true),
                &Progress::default(),
            )
            .unwrap_err();
            assert!(err.contains("the original is unchanged"), "{err}");
            assert!(!dest.join("moved").exists());
            assert_same_tree(&src, &to);
            drop(o);
        }
    }

    #[test]
    fn errors_and_cancel_leave_no_partial_copy() {
        let t = TestDir::new();
        sample(&t);
        // Cancelled before the first byte.
        let err = transfer(
            Action::Copy,
            t.checked(&t.path("src/item")),
            &t.path("dest/item"),
            &AtomicBool::new(true),
            &Progress::default(),
        )
        .unwrap_err();
        assert!(err.starts_with("stopped"), "{err}");
        assert!(!t.path("dest/item").exists(), "partial copy removed");
        // An unreadable file halfway: error, cleanup, original intact.
        if !rustix::process::geteuid().is_root() {
            t.write("src/item/sub/zz-locked", b"secret");
            fs::set_permissions(
                t.path("src/item/sub/zz-locked"),
                fs::Permissions::from_mode(0o000),
            )
            .unwrap();
            let err = go(
                Action::Move,
                t.checked(&t.path("src/item")),
                &t.path("dest"),
            );
            // Same disk: a move is a rename and does not need to read files.
            assert!(err.is_ok());
            go(
                Action::Move,
                t.checked(&t.path("dest/item")),
                &t.path("src"),
            )
            .unwrap();
            let err = go(
                Action::Copy,
                t.checked(&t.path("src/item")),
                &t.path("dest"),
            )
            .unwrap_err();
            assert!(
                err.contains("zz-locked") && err.contains("removed"),
                "{err}"
            );
            assert!(!t.path("dest/item").exists());
            assert!(t.path("src/item/a.txt").exists());
        }
    }

    #[test]
    fn special_files_stop_the_transfer() {
        let t = TestDir::new();
        sample(&t);
        rustix::fs::mknodat(
            rustix::fs::CWD,
            t.path("src/item/pipe"),
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        let err = go(
            Action::Copy,
            t.checked(&t.path("src/item")),
            &t.path("dest"),
        )
        .unwrap_err();
        assert!(err.contains("special file"), "{err}");
        assert!(!t.path("dest/item").exists());
    }

    #[test]
    fn verify_detects_differences() {
        let t = TestDir::new();
        t.write("a/x/f", b"one");
        t.write("b/x/f", b"two");
        let a = fsops::open_dir_strict(&t.path("a")).unwrap();
        let b = fsops::open_dir_strict(&t.path("b")).unwrap();
        let (p, never) = (Progress::default(), AtomicBool::new(false));
        let st = statx(&a, "x", NOFOLLOW, MASK).unwrap();
        let job = job(false, &st, &never, &p);
        let x = OsStr::new("x");
        assert!(verify_entry(&job, &a, x, &b, x).is_err());
        t.write("b/x/f", b"one");
        assert!(verify_entry(&job, &a, x, &b, x).is_ok());
        set_tag(&t.path("a/x/f"), b"v");
        assert!(
            verify_entry(&job, &a, x, &b, x).is_ok(),
            "a copy ignores xattrs"
        );
        let strict = Job {
            strict: true,
            ..job
        };
        let err = verify_entry(&strict, &a, x, &b, x).unwrap_err();
        assert!(err.contains("xattrs"), "{err}");
        t.write("b/x/extra", b"");
        assert!(verify_entry(&job, &a, x, &b, x).is_err());
    }

    fn job<'a>(strict: bool, st: &Statx, cancel: &'a AtomicBool, p: &'a Progress) -> Job<'a> {
        Job {
            strict,
            top: FsId::of(st),
            cancel,
            p,
        }
    }

    fn set_tag(path: &Path, value: &[u8]) {
        rustix::fs::setxattr(path, "user.tag", value, XattrFlags::empty()).unwrap();
    }

    fn tag(path: &Path) -> Option<Vec<u8>> {
        let mut buf = [0u8; 64];
        let n = rustix::fs::getxattr(path, "user.tag", &mut buf[..]).ok()?;
        Some(buf[..n].to_vec())
    }

    /// The copy step of a move (`strict`) or copy from `src/item` to `dest/`
    /// on the same disk, with `fault` injected.
    fn copy_step(t: &TestDir, strict: bool, fault: &'static str) -> Result<(), String> {
        let s = fsops::open_dir_strict(&t.path("src")).unwrap();
        let d = fsops::open_dir_strict(&t.path("dest")).unwrap();
        let st = statx(&s, "item", NOFOLLOW, MASK).unwrap();
        let (never, p) = (AtomicBool::new(false), Progress::default());
        FAULT.with(|f| f.set(fault));
        SYNCED.with(|s| s.borrow_mut().clear());
        let item = OsStr::new("item");
        let r = copy_verified(&job(strict, &st, &never, &p), &s, item, &d, item);
        FAULT.with(|f| f.set(""));
        r
    }

    #[test]
    fn move_to_other_disk_keeps_xattrs_owner_and_syncs_folders() {
        let t = TestDir::new();
        sample(&t);
        let Some((_other, dest)) = other_disk(&t) else {
            return; // no second file system available
        };
        set_tag(&t.path("src/item/a.txt"), b"file");
        set_tag(&t.path("src/item/sub"), b"dir");
        let owner = |p: &Path| {
            let m = fs::symlink_metadata(p).unwrap();
            (m.uid(), m.gid())
        };
        let before = owner(&t.path("src/item/a.txt"));
        SYNCED.with(|s| s.borrow_mut().clear());
        go(Action::Move, t.checked(&t.path("src/item")), &dest).unwrap();
        assert!(!t.path("src/item").exists());
        assert_eq!(tag(&dest.join("item/a.txt")).as_deref(), Some(&b"file"[..]));
        assert_eq!(tag(&dest.join("item/sub")).as_deref(), Some(&b"dir"[..]));
        assert_eq!(owner(&dest.join("item/a.txt")), before);
        // Every new folder and the destination folder itself, children first.
        let synced = SYNCED.with(|s| s.borrow().clone());
        assert_eq!(synced, ["sub", "item", "."]);
    }

    #[test]
    fn move_stops_when_xattrs_cannot_come_along() {
        let t = TestDir::new();
        sample(&t);
        set_tag(&t.path("src/item/sub/big.bin"), b"x");
        let err = copy_step(&t, true, "xattr").unwrap_err();
        assert!(err.contains("xattrs") && err.contains("big.bin"), "{err}");
        assert!(err.contains("the copy was removed"), "{err}");
        assert!(!t.path("dest/item").exists());
        assert_eq!(
            tag(&t.path("src/item/sub/big.bin")).as_deref(),
            Some(&b"x"[..])
        );
        // A copy takes what it can and goes on.
        copy_step(&t, false, "xattr").unwrap();
        assert!(t.path("dest/item/sub/big.bin").exists());
    }

    #[test]
    fn move_stops_when_owner_cannot_come_along() {
        let t = TestDir::new();
        sample(&t);
        let err = copy_step(&t, true, "chown").unwrap_err();
        assert!(err.contains("owner"), "{err}");
        assert!(!t.path("dest/item").exists());
        assert!(t.path("src/item/a.txt").exists());
        // A copy never changes the owner: it becomes the user's own.
        copy_step(&t, false, "chown").unwrap();
    }

    #[test]
    fn new_folders_are_synced_before_success() {
        let t = TestDir::new();
        sample(&t);
        copy_step(&t, false, "").unwrap();
        let synced = SYNCED.with(|s| s.borrow().clone());
        assert_eq!(synced, ["sub", "item", "."]);
    }

    #[test]
    fn cleanup_only_removes_what_this_program_made() {
        let t = TestDir::new();
        sample(&t);
        // Someone else puts `item` in the destination after the checks.
        t.write("dest/item/theirs.txt", b"not ours");
        let err = copy_step(&t, true, "").unwrap_err();
        assert!(err.contains("nothing was created"), "{err}");
        assert_eq!(
            fs::read(t.path("dest/item/theirs.txt")).unwrap(),
            b"not ours"
        );
        // And removal by identity refuses a different item with that name.
        let d = fsops::open_dir_strict(&t.path("dest")).unwrap();
        let (never, p) = (AtomicBool::new(false), Progress::default());
        let err = remove_at(&d, OsStr::new("item"), Some((1, 1)), 0, &never, &p).unwrap_err();
        assert!(err.contains("not made by this program"), "{err}");
        assert!(t.path("dest/item/theirs.txt").exists());
    }
}
