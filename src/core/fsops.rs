//! Shared helpers for destructive file operations: opening directories
//! without following symlinks, and splitting a checked path.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

use rustix::fs::{
    AtFlags, CWD, FileType, Mode, OFlags, RawDir, Statx, StatxAttributes, StatxFlags, openat, statx,
};

/// Directory open flags: never follow a symlink, only directories.
pub const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub const STAT_MASK: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::MODE)
    .union(StatxFlags::UID)
    .union(StatxFlags::INO)
    .union(StatxFlags::MNT_ID);

pub const NOFOLLOW: AtFlags = AtFlags::SYMLINK_NOFOLLOW.union(AtFlags::NO_AUTOMOUNT);

/// Open an absolute directory path one component at a time with
/// `O_NOFOLLOW`, so no symlink anywhere in the path is followed.
pub fn open_dir_strict(dir: &Path) -> io::Result<OwnedFd> {
    let mut fd = openat(CWD, "/", DIR_FLAGS, Mode::empty())?;
    for comp in dir.components() {
        match comp {
            Component::RootDir => {}
            Component::Normal(name) => fd = openat(&fd, name, DIR_FLAGS, Mode::empty())?,
            _ => return Err(io::Error::other("path is not normalized")),
        }
    }
    Ok(fd)
}

/// All names in a directory except `.` and `..`. Read completely before
/// anything is changed in it.
pub fn list_names(dir: &OwnedFd) -> io::Result<Vec<OsString>> {
    let mut names = Vec::new();
    let mut buf = Vec::with_capacity(16 * 1024);
    let mut iter = RawDir::new(dir, buf.spare_capacity_mut());
    while let Some(entry) = iter.next() {
        let n = entry?.file_name().to_bytes().to_vec();
        if n != b"." && n != b".." {
            names.push(OsStr::from_bytes(&n).to_os_string());
        }
    }
    Ok(names)
}

/// Open directory `name` in `parent` and verify it is the inode that was
/// just stat'ed (it was not swapped for something else in between).
pub fn open_same_dir(parent: &OwnedFd, name: &OsStr, expected: &Statx) -> Result<OwnedFd, String> {
    let fd = openat(parent, name, DIR_FLAGS, Mode::empty()).map_err(|e| e.to_string())?;
    let st = statx(&fd, "", AtFlags::EMPTY_PATH, STAT_MASK).map_err(|e| e.to_string())?;
    if st.stx_ino != expected.stx_ino || FsId::of(&st) != FsId::of(expected) {
        return Err("folder changed meanwhile; stopped".to_owned());
    }
    Ok(fd)
}

/// `(parent, name)` of an absolute, normalized path (as returned by
/// `Guard::check`).
pub fn split(path: &Path) -> io::Result<(&Path, &OsStr)> {
    match (path.parent(), path.components().next_back()) {
        (Some(parent), Some(Component::Normal(name))) => Ok((parent, name)),
        _ => Err(io::Error::other("path without a name")),
    }
}

pub fn is_dir(st: &Statx) -> bool {
    FileType::from_raw_mode(st.stx_mode.into()) == FileType::Directory
}

pub fn is_mount_root(st: &Statx) -> bool {
    st.stx_attributes_mask.contains(StatxAttributes::MOUNT_ROOT)
        && st.stx_attributes.contains(StatxAttributes::MOUNT_ROOT)
}

pub fn dev(st: &Statx) -> u64 {
    (u64::from(st.stx_dev_major) << 32) | u64::from(st.stx_dev_minor)
}

/// Same file system position: mount id and device. Directories that differ
/// (other mounts, nested btrfs subvolumes) are never entered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FsId {
    pub mnt: u64,
    pub dev: u64,
}

impl FsId {
    pub fn of(st: &Statx) -> Self {
        FsId {
            mnt: st.stx_mnt_id,
            dev: dev(st),
        }
    }
}
