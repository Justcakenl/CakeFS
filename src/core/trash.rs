//! Freedesktop trash (Trash specification 1.0).
//!
//! An item goes to the home trash (`$XDG_DATA_HOME/Trash`) if it is on the
//! same mount, otherwise to the trash at the top of its own mount
//! (`$topdir/.Trash/$uid` or `$topdir/.Trash-$uid`). The move is always a
//! `rename`: it never copies between disks and never deletes. If no trash
//! can be used, the item is refused and stays where it is.

use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use rustix::fs::{
    AtFlags, CWD, Mode, OFlags, RenameFlags, mkdirat, openat, renameat_with, statx, unlinkat,
};
use rustix::io::Errno;

use crate::core::delete::{Progress, remove_at};
use crate::core::entry::Done;
use crate::core::fsops::{self, DIR_FLAGS, NOFOLLOW, STAT_MASK};
use crate::core::log::{Edit, Log};
use crate::core::mounts;

/// A stray `.trashinfo` this young may belong to an item being trashed
/// right now (the info file is written before the item moves): kept.
pub const STRAY_MIN_AGE_SECS: i64 = 60;

/// A trash folder that exists (found by [`Trash::roots`]; nothing created).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashRoot {
    /// The folder holding `files` and `info`.
    pub root: PathBuf,
    /// Top of the disk for `$topdir` trashes; `None` for the home trash.
    pub topdir: Option<PathBuf>,
}

/// Where a trashed item came from, according to its `.trashinfo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub path: PathBuf,
    /// `YYYY-MM-DD HH:MM`; `None` when missing or not exactly
    /// `YYYY-MM-DDTHH:MM:SS`.
    pub deleted: Option<String>,
}

pub struct Trash {
    /// `$XDG_DATA_HOME` (default `~/.local/share`).
    data_home: PathBuf,
    uid: u32,
}

/// A usable trash directory with its `files` and `info` subdirectories.
struct TrashDir {
    /// Path of the trash folder (the one holding `files` and `info`).
    root: PathBuf,
    files: OwnedFd,
    info: OwnedFd,
    /// Top of the mount for `$topdir` trashes (Path is stored relative to
    /// it); `None` for the home trash (absolute Path).
    topdir: Option<PathBuf>,
}

impl Trash {
    pub fn new(data_home: PathBuf) -> Self {
        Trash {
            data_home,
            uid: rustix::process::getuid().as_raw(),
        }
    }

    /// `$XDG_DATA_HOME` if absolute, else `$HOME/.local/share`.
    pub fn data_home(xdg_data_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
        match xdg_data_home.map(PathBuf::from) {
            Some(x) if x.is_absolute() => Some(x),
            _ => {
                let home = PathBuf::from(home?);
                home.is_absolute().then(|| home.join(".local/share"))
            }
        }
    }

    /// Move `path` (checked by the safety guard) into the trash. Returns
    /// where it is now (`<trash>/files/NAME`).
    pub fn put(&self, path: &Path) -> Result<PathBuf, String> {
        let (parent, name) = fsops::split(path).map_err(|e| e.to_string())?;
        let pfd = fsops::open_dir_strict(parent).map_err(|e| format!("cannot open folder: {e}"))?;
        let st = statx(&pfd, name, NOFOLLOW, STAT_MASK).map_err(|e| e.to_string())?;
        let trash = self
            .trash_for(st.stx_mnt_id)
            .map_err(|e| format!("{e}; nothing was moved"))?;
        let stored_path = match &trash.topdir {
            None => path.to_path_buf(),
            Some(top) => path
                .strip_prefix(top)
                .map(Path::to_path_buf)
                .unwrap_or_else(|_| path.to_path_buf()),
        };
        let stored = move_into(&pfd, name, &trash, &stored_path)?;
        Ok(trash.root.join("files").join(stored))
    }

    /// Put `<trash>/files/NAME` (from [`Trash::put`]) back at `to`, which
    /// is where it was; only the name may differ ("keep both"). The info
    /// file must agree that it came from that folder. Never overwrites
    /// (`RENAME_NOREPLACE`); the info file goes only after the item is back.
    pub fn restore(&self, item: &Path, to: &Path) -> Result<(), String> {
        let (files_dir, root, stored) = trash_item(item)?;
        let topdir = self.topdir_of(root)?;
        let (to_dir, to_name) = fsops::split(to).map_err(|e| e.to_string())?;
        self.restore_allowed(item, to_dir)?;
        let files = fsops::open_dir_strict(files_dir).map_err(|e| format!("trash: {e}"))?;
        let info_dir =
            fsops::open_dir_strict(&root.join("info")).map_err(|e| format!("trash: {e}"))?;
        let mut info_name = stored.to_os_string();
        info_name.push(".trashinfo");
        let was = parse_info(&read_info(&info_dir, &info_name)?, topdir.as_deref())?;
        if was.parent() != Some(to_dir) {
            return Err(format!(
                "the trash info says it came from {}; nothing was restored",
                was.parent().unwrap_or(&was).display()
            ));
        }
        let dest = fsops::open_dir_strict(to_dir).map_err(|e| format!("destination: {e}"))?;
        renameat_with(&files, stored, &dest, to_name, RenameFlags::NOREPLACE).map_err(
            |e| match e {
                Errno::EXIST => "already exists; nothing was overwritten".to_owned(),
                Errno::XDEV => "other disk than the trash; nothing was restored".to_owned(),
                e => format!("restoring failed: {e}"),
            },
        )?;
        // The item is back; a leftover info file only shows as a stale entry.
        unlinkat(&info_dir, &info_name, AtFlags::empty())
            .map_err(|e| format!("restored, but the trash info could not be removed: {e}"))
    }

    /// Restoring never goes into `/` or a folder right under it (like
    /// `/opt`), whatever a `.trashinfo` says. The one exception is the top
    /// of the disk that holds the item's own trash: its `.trashinfo` path is
    /// bound to that disk. `to_dir` is the resolved destination folder.
    pub fn restore_allowed(&self, item: &Path, to_dir: &Path) -> Result<(), String> {
        let (_, root, _) = trash_item(item)?;
        let topdir = self.topdir_of(root)?;
        let slash = Path::new("/");
        if to_dir == slash || (to_dir.parent() == Some(slash) && topdir.as_deref() != Some(to_dir))
        {
            return Err(format!(
                "{} is a top folder and protected; nothing was restored",
                to_dir.display()
            ));
        }
        Ok(())
    }

    /// Delete `<trash>/files/NAME` for good, then its `.trashinfo` (none is
    /// fine: an item without info). Only inside a real trash folder; works
    /// on folder descriptors and never follows a symlink (`remove_at`).
    pub fn empty(
        &self,
        item: &Path,
        cancel: &AtomicBool,
        progress: &Progress,
    ) -> Result<(), String> {
        let (files_dir, root, stored) = trash_item(item)?;
        self.topdir_of(root)?;
        let files = fsops::open_dir_strict(files_dir).map_err(|e| format!("trash: {e}"))?;
        let info_dir =
            fsops::open_dir_strict(&root.join("info")).map_err(|e| format!("trash: {e}"))?;
        remove_at(&files, stored, None, 0, cancel, progress)?;
        let mut info_name = stored.to_os_string();
        info_name.push(".trashinfo");
        match unlinkat(&info_dir, &info_name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(e) => Err(format!(
                "deleted, but the trash info could not be removed: {e}"
            )),
        }
    }

    /// Remove `<trash>/info/NAME.trashinfo` that has no item
    /// `<trash>/files/NAME` (left behind by another program or a crash).
    /// Only in a real trash folder, on folder descriptors, never through a
    /// symlink, only a regular file older than [`STRAY_MIN_AGE_SECS`];
    /// checked again right before, logged first. In dry-run only logged.
    pub fn drop_stray_info(&self, log: &Log, info_file: &Path) -> Result<Done, String> {
        let (info_dir, name) = fsops::split(info_file).map_err(|e| e.to_string())?;
        let root = info_dir
            .parent()
            .filter(|_| info_dir.file_name() == Some(OsStr::new("info")))
            .ok_or("not an info file in a trash folder")?;
        self.topdir_of(root)?;
        let stored = name
            .as_bytes()
            .strip_suffix(b".trashinfo")
            .filter(|b| !b.is_empty())
            .map(OsStr::from_bytes)
            .ok_or("not a .trashinfo file")?;
        let info = fsops::open_dir_strict(info_dir).map_err(|e| format!("trash: {e}"))?;
        let files =
            fsops::open_dir_strict(&root.join("files")).map_err(|e| format!("trash: {e}"))?;
        let mask = STAT_MASK | rustix::fs::StatxFlags::MTIME;
        let st = statx(&info, name, NOFOLLOW, mask).map_err(|e| e.to_string())?;
        if rustix::fs::FileType::from_raw_mode(st.stx_mode.into())
            != rustix::fs::FileType::RegularFile
        {
            return Err("not a regular file; left alone".to_owned());
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let has_mtime = st.stx_mask & rustix::fs::StatxFlags::MTIME.bits() != 0;
        if !has_mtime || now - st.stx_mtime.tv_sec < STRAY_MIN_AGE_SECS {
            return Err(
                "written less than a minute ago (maybe being trashed now); left alone".to_owned(),
            );
        }
        match statx(&files, stored, NOFOLLOW, STAT_MASK) {
            Err(Errno::NOENT) => {}
            Ok(_) => return Err("its item is in the trash; left alone".to_owned()),
            Err(e) => return Err(format!("cannot check its item: {e}; left alone")),
        }
        let planned = log
            .plan_edit(Edit::DropInfo, info_file, None)
            .map_err(|e| format!("the action log cannot be written ({e}); nothing removed"))?;
        if log.dry_run() {
            planned.finish(Ok(())).map_err(|e| e.to_string())?;
            return Ok(Done::DryRun);
        }
        let result = unlinkat(&info, name, AtFlags::empty()).map_err(|e| e.to_string());
        let logged = planned.finish(result.as_ref().map(|_| ()).map_err(String::as_str));
        result?;
        logged.map_err(|e| format!("removed, but the log could not be finished ({e})"))?;
        Ok(Done::Done)
    }

    /// The trash folders that exist, to show them: the home trash, and
    /// `$top/.Trash/$uid` and `$top/.Trash-$uid` for every folder in
    /// `mount_points`. Read only: nothing is created. A trash (and its
    /// `files` and `info`) must be a real folder, never a symlink, owned by
    /// this user; `.Trash` must be sticky. Anything else is skipped.
    pub fn roots(&self, mount_points: &[PathBuf]) -> Vec<TrashRoot> {
        let uid = self.uid;
        let mut out: Vec<TrashRoot> = Vec::new();
        let mut add = |root: PathBuf, topdir: Option<PathBuf>, fd: Option<OwnedFd>| {
            if let Some(fd) = fd
                && existing_private_dir(&fd, OsStr::new("files"), uid).is_some()
                && existing_private_dir(&fd, OsStr::new("info"), uid).is_some()
                && !out.iter().any(|r| r.root == root)
            {
                out.push(TrashRoot { root, topdir });
            }
        };
        if let Ok(data) = openat(CWD, &self.data_home, DIR_FLAGS, Mode::empty()) {
            let fd = existing_private_dir(&data, OsStr::new("Trash"), uid);
            add(self.data_home.join("Trash"), None, fd);
        }
        let uid_name = OsString::from(uid.to_string());
        let own = OsString::from(format!(".Trash-{uid}"));
        for top in mount_points {
            let Ok(topfd) = fsops::open_dir_strict(top) else {
                continue;
            };
            let shared = openat(&topfd, ".Trash", DIR_FLAGS, Mode::empty())
                .ok()
                .filter(|fd| {
                    statx(fd, "", AtFlags::EMPTY_PATH, STAT_MASK)
                        .is_ok_and(|st| st.stx_mode & 0o1000 != 0)
                });
            if let Some(shared) = shared {
                let fd = existing_private_dir(&shared, &uid_name, uid);
                add(top.join(".Trash").join(&uid_name), Some(top.clone()), fd);
            }
            let fd = existing_private_dir(&topfd, &own, uid);
            add(top.join(&own), Some(top.clone()), fd);
        }
        out
    }

    /// `None` for the home trash; the top of the mount for `$topdir/.Trash/$uid`
    /// and `$topdir/.Trash-$uid`; anything else is not a trash.
    fn topdir_of(&self, root: &Path) -> Result<Option<PathBuf>, String> {
        if root == self.data_home.join("Trash") {
            return Ok(None);
        }
        let uid = self.uid.to_string();
        let name = root.file_name().and_then(OsStr::to_str);
        let parent = root.parent();
        if name == Some(format!(".Trash-{uid}").as_str()) {
            return Ok(parent.map(Path::to_path_buf));
        }
        if name == Some(uid.as_str())
            && parent.and_then(Path::file_name) == Some(OsStr::new(".Trash"))
        {
            return Ok(parent.and_then(Path::parent).map(Path::to_path_buf));
        }
        Err(format!("{} is not a trash folder", root.display()))
    }

    /// The trash on the same mount as the item.
    fn trash_for(&self, item_mnt: u64) -> Result<TrashDir, String> {
        if let Ok(home) = self.home_trash()
            && let Ok(st) = statx(&home, "", AtFlags::EMPTY_PATH, STAT_MASK)
            && st.stx_mnt_id == item_mnt
        {
            return open_subdirs(&home, None, self.data_home.join("Trash"));
        }
        let all = mounts::read_mounts().map_err(|e| format!("cannot read the mount list: {e}"))?;
        let top = all
            .iter()
            .find(|m| m.id == item_mnt)
            .ok_or("disk of this item not found")?
            .mount_point
            .clone();
        let topfd = fsops::open_dir_strict(&top)
            .map_err(|e| format!("cannot open {}: {e}", top.display()))?;
        let (dir, rel) = topdir_trash(&topfd, self.uid).map_err(|e| {
            format!(
                "no trash possible on {} ({e}); use {} to delete permanently",
                top.display(),
                crate::core::keys::show(crate::core::keys::Group::Files, "D")
            )
        })?;
        let root = top.join(rel);
        open_subdirs(&dir, Some(top), root)
    }

    /// `$XDG_DATA_HOME/Trash`, created (0700) if missing.
    fn home_trash(&self) -> io::Result<OwnedFd> {
        std::fs::create_dir_all(&self.data_home)?;
        let data = openat(CWD, &self.data_home, DIR_FLAGS, Mode::empty())?;
        ensure_private_dir(&data, OsStr::new("Trash"), self.uid)
    }
}

/// `$topdir/.Trash/$uid` if `.Trash` is a real sticky directory, else
/// `$topdir/.Trash-$uid` (spec 1.0, "Trash directories").
fn topdir_trash(top: &OwnedFd, uid: u32) -> io::Result<(OwnedFd, PathBuf)> {
    let uid_name = OsString::from(uid.to_string());
    if let Ok(st) = statx(top, ".Trash", NOFOLLOW, STAT_MASK)
        && fsops::is_dir(&st)
        && st.stx_mode & 0o1000 != 0
        && let Ok(shared) = openat(top, ".Trash", DIR_FLAGS, Mode::empty())
        && let Ok(mine) = ensure_private_dir(&shared, &uid_name, uid)
    {
        return Ok((mine, Path::new(".Trash").join(uid_name)));
    }
    let own = format!(".Trash-{uid}");
    ensure_private_dir(top, OsStr::new(&own), uid).map(|fd| (fd, PathBuf::from(own)))
}

/// `<root>/files/NAME` split into `<root>/files`, `<root>` and NAME.
fn trash_item(item: &Path) -> Result<(&Path, &Path, &OsStr), String> {
    let (files_dir, stored) = fsops::split(item).map_err(|e| e.to_string())?;
    let root = files_dir
        .parent()
        .filter(|_| files_dir.file_name() == Some(OsStr::new("files")))
        .ok_or("not an item in a trash folder")?;
    Ok((files_dir, root, stored))
}

/// The existing folder `name` in `parent` (never through a symlink, never
/// created), if it is owned by `uid`.
fn existing_private_dir(parent: &OwnedFd, name: &OsStr, uid: u32) -> Option<OwnedFd> {
    let fd = openat(parent, name, DIR_FLAGS, Mode::empty()).ok()?;
    let st = statx(&fd, "", AtFlags::EMPTY_PATH, STAT_MASK).ok()?;
    (st.stx_uid == uid).then_some(fd)
}

/// Where `<trash>/files/NAME` came from: `info/NAME.trashinfo` (`info` is
/// the open `info` folder), checked exactly like [`Trash::restore`] does.
pub fn origin(info: &OwnedFd, stored: &OsStr, topdir: Option<&Path>) -> Result<Origin, String> {
    let mut info_name = stored.to_os_string();
    info_name.push(".trashinfo");
    let data = read_info(info, &info_name)?;
    Ok(Origin {
        path: parse_info(&data, topdir)?,
        deleted: deletion_date(&data),
    })
}

/// The `DeletionDate=` of a `.trashinfo` as `YYYY-MM-DD HH:MM`: only when
/// there is exactly one, exactly `YYYY-MM-DDTHH:MM:SS` with every number
/// in range. For display only; no side effects.
pub fn deletion_date(data: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(data).ok()?;
    let mut values = text.lines().filter_map(|l| l.strip_prefix("DeletionDate="));
    let (Some(v), None) = (values.next(), values.next()) else {
        return None;
    };
    let shape = v.len() == 19
        && v.bytes().enumerate().all(|(i, c)| match i {
            4 | 7 => c == b'-',
            10 => c == b'T',
            13 | 16 => c == b':',
            _ => c.is_ascii_digit(),
        });
    if !shape {
        return None;
    }
    let n = |r: std::ops::Range<usize>| v[r].parse::<u32>().ok();
    let (month, day) = (n(5..7)?, n(8..10)?);
    let (hour, min, sec) = (n(11..13)?, n(14..16)?, n(17..19)?);
    let ok =
        (1..=12).contains(&month) && (1..=31).contains(&day) && hour < 24 && min < 60 && sec < 61;
    ok.then(|| format!("{} {}", &v[..10], &v[11..16]))
}

/// Open `name` in `parent`, creating it with mode 0700 if missing. Must be a
/// real directory (not a symlink) owned by `uid`.
fn ensure_private_dir(parent: &OwnedFd, name: &OsStr, uid: u32) -> io::Result<OwnedFd> {
    match mkdirat(parent, name, Mode::from_raw_mode(0o700)) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(e) => return Err(e.into()),
    }
    let fd = openat(parent, name, DIR_FLAGS, Mode::empty())?;
    let st = statx(&fd, "", AtFlags::EMPTY_PATH, STAT_MASK)?;
    if st.stx_uid != uid {
        return Err(io::Error::other(format!(
            "{} is not yours",
            name.to_string_lossy()
        )));
    }
    Ok(fd)
}

fn open_subdirs(
    trash: &OwnedFd,
    topdir: Option<PathBuf>,
    root: PathBuf,
) -> Result<TrashDir, String> {
    let sub = |name: &str| {
        ensure_private_dir(trash, OsStr::new(name), rustix::process::getuid().as_raw())
            .map_err(|e| format!("trash/{name} not usable: {e}"))
    };
    Ok(TrashDir {
        root,
        files: sub("files")?,
        info: sub("info")?,
        topdir,
    })
}

/// Write `info/NAME.trashinfo` (O_EXCL makes NAME unique), then rename the
/// item to `files/NAME` without replacing anything. On failure the info
/// file is removed again and the item stays in place.
fn move_into(
    pfd: &OwnedFd,
    name: &OsStr,
    trash: &TrashDir,
    stored: &Path,
) -> Result<OsString, String> {
    let info = trashinfo(stored);
    let base = trimmed_base(name.as_bytes());
    for n in 1..=10_000u32 {
        let mut cand = base.to_vec();
        if n > 1 {
            cand.extend_from_slice(format!(".{n}").as_bytes());
        }
        let cand = OsStr::from_bytes(&cand);
        let mut info_name = cand.to_os_string();
        info_name.push(".trashinfo");
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = match openat(&trash.info, &info_name, flags, Mode::from_raw_mode(0o600)) {
            Ok(fd) => fd,
            Err(Errno::EXIST) => continue,
            Err(e) => return Err(format!("cannot write trashinfo: {e}")),
        };
        let written = std::fs::File::from(fd);
        let wrote = (&written)
            .write_all(info.as_bytes())
            .and_then(|()| written.sync_all());
        drop(written);
        if let Err(e) = wrote {
            let _ = unlinkat(&trash.info, &info_name, AtFlags::empty());
            return Err(format!("cannot write trashinfo: {e}"));
        }
        match renameat_with(pfd, name, &trash.files, cand, RenameFlags::NOREPLACE) {
            Ok(()) => return Ok(cand.to_os_string()),
            Err(Errno::EXIST) => {
                let _ = unlinkat(&trash.info, &info_name, AtFlags::empty());
            }
            Err(e) => {
                let _ = unlinkat(&trash.info, &info_name, AtFlags::empty());
                return Err(if e == Errno::XDEV {
                    "other disk than the trash; nothing was moved".to_owned()
                } else {
                    format!("moving failed: {e}")
                });
            }
        }
    }
    Err("no free name in the trash".to_owned())
}

/// Largest `.trashinfo` file read; real ones are a few hundred bytes.
const MAX_INFO: usize = 64 << 10;

/// The bytes of `info/NAME.trashinfo`: a regular file, never through a
/// symlink, at most [`MAX_INFO`] bytes.
fn read_info(info_dir: &OwnedFd, name: &OsStr) -> Result<Vec<u8>, String> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let bad = |e: String| format!("trash info: {e}; nothing was restored");
    let fd = openat(info_dir, name, flags, Mode::empty()).map_err(|e| bad(e.to_string()))?;
    let st = statx(&fd, "", AtFlags::EMPTY_PATH, STAT_MASK).map_err(|e| bad(e.to_string()))?;
    if rustix::fs::FileType::from_raw_mode(st.stx_mode.into()) != rustix::fs::FileType::RegularFile
    {
        return Err(bad("not a regular file".to_owned()));
    }
    let mut data = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(std::fs::File::from(fd), MAX_INFO as u64 + 1),
        &mut data,
    )
    .map_err(|e| bad(e.to_string()))?;
    if data.len() > MAX_INFO {
        return Err(bad("too large".to_owned()));
    }
    Ok(data)
}

/// The original path in a `.trashinfo` file (untrusted input). The first
/// line must be `[Trash Info]` and there must be exactly one `Path=`. The
/// value is percent-decoded strictly and may not contain NUL, `.` or `..`
/// parts. The home trash needs an absolute path; a `$topdir` trash takes a
/// relative one against `topdir`, or an absolute one inside `topdir`.
pub fn parse_info(data: &[u8], topdir: Option<&Path>) -> Result<PathBuf, String> {
    let bad = |why: &str| format!("trash info: {why}; nothing was restored");
    let text = std::str::from_utf8(data).map_err(|_| bad("not text"))?;
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("[Trash Info]") {
        return Err(bad("no [Trash Info] header"));
    }
    let mut paths = text.lines().filter_map(|l| l.strip_prefix("Path="));
    let (Some(raw), None) = (paths.next(), paths.next()) else {
        return Err(bad("not exactly one Path="));
    };
    let bytes = url_decode(raw).ok_or_else(|| bad("bad %-encoding"))?;
    if bytes.is_empty() || bytes.contains(&0) {
        return Err(bad("empty path or NUL byte"));
    }
    let path = PathBuf::from(OsStr::from_bytes(&bytes));
    let parts_ok = path.components().all(|c| {
        matches!(
            c,
            std::path::Component::RootDir | std::path::Component::Normal(_)
        )
    }) && !bytes.split(|&b| b == b'/').any(|p| p == b"." || p == b"..");
    if !parts_ok {
        return Err(bad("'.' or '..' in the path"));
    }
    match topdir {
        None if path.is_absolute() => Ok(path),
        None => Err(bad("relative path in the home trash")),
        Some(top) if path.is_absolute() => {
            if path.starts_with(top) && path != top {
                Ok(path)
            } else {
                Err(bad("path outside the disk of this trash"))
            }
        }
        Some(top) => Ok(top.join(path)),
    }
}

/// Strict `%XX` decoding; `None` for a broken or incomplete escape.
fn url_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            if !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(out)
}

/// Leave room for `.N.trashinfo` within the 255-byte name limit.
fn trimmed_base(name: &[u8]) -> &[u8] {
    &name[..name.len().min(200)]
}

fn trashinfo(path: &Path) -> String {
    format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        url_encode(path.as_os_str().as_bytes()),
        local_timestamp()
    )
}

/// Percent-encode everything except unreserved characters and `/`.
fn url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Local time `YYYY-MM-DDThh:mm:ss`, as the spec asks.
fn local_timestamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as libc::time_t;
    // SAFETY: localtime_r only writes to the `tm` we pass; both pointers are
    // valid for the duration of the call.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return "1970-01-01T00:00:00".to_owned();
        }
        tm
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn read_info(t: &TestDir, name: &str) -> String {
        fs::read_to_string(t.path("data/Trash/info").join(format!("{name}.trashinfo"))).unwrap()
    }

    #[test]
    fn restore_never_goes_to_a_top_folder_and_empty_stays_in_the_trash() {
        let t = TestDir::new();
        let trash = Trash::new(t.path("data"));
        let uid = rustix::process::getuid().as_raw();
        let item = t.path("data/Trash/files/x");
        for top in ["/", "/opt", "/mnt", "/tmp", "/home"] {
            assert!(
                trash.restore_allowed(&item, Path::new(top)).is_err(),
                "{top}"
            );
        }
        assert!(trash.restore_allowed(&item, Path::new("/mnt/data")).is_ok());
        // The top of the disk that holds the item's own trash is fine.
        let on_disk = PathBuf::from(format!("/mnt/.Trash-{uid}/files/x"));
        assert!(trash.restore_allowed(&on_disk, Path::new("/mnt")).is_ok());
        assert!(trash.restore_allowed(&on_disk, Path::new("/opt")).is_err());
        let on_root = PathBuf::from(format!("/.Trash-{uid}/files/x"));
        assert!(trash.restore_allowed(&on_root, Path::new("/")).is_err());
        assert!(trash.restore_allowed(&on_root, Path::new("/opt")).is_err());
        assert!(
            trash
                .restore_allowed(&t.path("work/files/x"), &t.path("work"))
                .is_err()
        );
        // Emptying: a folder with a link to the outside; the outside stays.
        t.write("outside/keep.txt", b"keep");
        t.write("work/dir/inner.txt", b"x");
        symlink(t.path("outside"), t.path("work/dir/link")).unwrap();
        let stored = trash.put(&t.path("work/dir")).unwrap();
        let (cancel, progress) = (AtomicBool::new(false), Progress::default());
        trash.empty(&stored, &cancel, &progress).unwrap();
        assert!(!stored.exists());
        assert_eq!(fs::read_dir(t.path("data/Trash/info")).unwrap().count(), 0);
        assert_eq!(fs::read(t.path("outside/keep.txt")).unwrap(), b"keep");
        // An item without info goes too; anything outside a trash never.
        t.write("data/Trash/files/orphan", b"o");
        trash
            .empty(&t.path("data/Trash/files/orphan"), &cancel, &progress)
            .unwrap();
        assert!(!t.path("data/Trash/files/orphan").exists());
        t.write("work/files/x", b"x");
        assert!(
            trash
                .empty(&t.path("work/files/x"), &cancel, &progress)
                .is_err()
        );
        assert!(t.path("work/files/x").exists());
    }

    #[test]
    fn hostile_trash_info_is_refused() {
        let ok = |d: &str, top: Option<&str>| parse_info(d.as_bytes(), top.map(Path::new));
        let info = |p: &str| format!("[Trash Info]\nPath={p}\nDeletionDate=2026-01-01T00:00:00\n");
        assert_eq!(
            ok(&info("/home/u/a%20b.txt"), None),
            Ok(PathBuf::from("/home/u/a b.txt"))
        );
        assert_eq!(
            ok(&info("dir/x"), Some("/mnt/d")),
            Ok(PathBuf::from("/mnt/d/dir/x"))
        );
        assert_eq!(
            ok(&info("/mnt/d/x"), Some("/mnt/d")),
            Ok(PathBuf::from("/mnt/d/x"))
        );
        for (bad, top) in [
            (info("/home/u/../../etc/passwd"), None),
            (info("/home/u/%2e%2e/x"), None),
            (info("/home/u/./x"), None),
            (info("../escape"), Some("/mnt/d")),
            (info("dir/%2E%2E/%2e%2e/x"), Some("/mnt/d")),
            (info("/etc/passwd"), Some("/mnt/d")),
            (info("/mnt/d"), Some("/mnt/d")),
            (info("/mnt/dx/y"), Some("/mnt/d")),
            (info("relative"), None),
            (info("/a%00b"), None),
            (info("/a%2"), None),
            (info("/a%zz"), None),
            (info(""), None),
            (format!("{}Path=/home/u/other\n", info("/home/u/a")), None),
            ("[Something]\nPath=/home/u/a\n".to_owned(), None),
            ("[Trash Info]\nDeletionDate=x\n".to_owned(), None),
        ] {
            assert!(ok(&bad, top).is_err(), "{bad:?} {top:?}");
        }
        assert!(
            parse_info(b"[Trash Info]\nPath=/\xff\n", None).is_err(),
            "not UTF-8 text"
        );
    }

    #[test]
    fn restore_puts_back_never_overwrites_and_checks_the_info() {
        let t = TestDir::new();
        let trash = Trash::new(t.path("data"));
        t.write("work/a.txt", b"a");
        t.write("work/b.txt", b"b");
        let a = trash.put(&t.path("work/a.txt")).unwrap();
        assert_eq!(a, t.path("data/Trash/files/a.txt"));
        // Taken again: refused, both stay as they are.
        t.write("work/a.txt", b"new");
        let e = trash.restore(&a, &t.path("work/a.txt")).unwrap_err();
        assert!(e.contains("already exists"), "{e}");
        assert_eq!(fs::read(t.path("work/a.txt")).unwrap(), b"new");
        assert!(a.exists() && t.path("data/Trash/info/a.txt.trashinfo").exists());
        // Another folder than the info says: refused.
        fs::create_dir_all(t.path("elsewhere")).unwrap();
        let e = trash.restore(&a, &t.path("elsewhere/a.txt")).unwrap_err();
        assert!(e.contains("came from"), "{e}");
        // Keep both: back under another name; the info file goes.
        trash.restore(&a, &t.path("work/a (2).txt")).unwrap();
        assert_eq!(fs::read(t.path("work/a (2).txt")).unwrap(), b"a");
        assert!(!a.exists() && !t.path("data/Trash/info/a.txt.trashinfo").exists());
        // A tampered info file (Path points elsewhere) or a symlink as info.
        let b = trash.put(&t.path("work/b.txt")).unwrap();
        let info = t.path("data/Trash/info/b.txt.trashinfo");
        fs::write(&info, "[Trash Info]\nPath=/etc/b.txt\n").unwrap();
        assert!(trash.restore(&b, &t.path("work/b.txt")).is_err());
        fs::remove_file(&info).unwrap();
        t.write(
            "real-info",
            format!("[Trash Info]\nPath={}\n", t.path("work/b.txt").display()).as_bytes(),
        );
        symlink(t.path("real-info"), &info).unwrap();
        let e = trash.restore(&b, &t.path("work/b.txt")).unwrap_err();
        assert!(e.contains("trash info"), "{e}");
        assert!(b.exists() && !t.path("work/b.txt").exists());
        // Only items in a trash folder.
        let e = trash
            .restore(&t.path("work/a (2).txt"), &t.path("work/z"))
            .unwrap_err();
        assert!(e.contains("trash"), "{e}");
    }

    #[test]
    fn file_and_dir_go_to_home_trash_with_info() {
        let t = TestDir::new();
        let trash = Trash::new(t.path("data"));
        t.write("work/report 1.txt", b"hello");
        t.write("work/dir/inner", b"x");
        let file = t.path("work/report 1.txt");
        trash.put(t.checked(&file)).unwrap();
        trash.put(t.checked(&t.path("work/dir"))).unwrap();

        assert!(!file.exists());
        assert_eq!(
            fs::read(t.path("data/Trash/files/report 1.txt")).unwrap(),
            b"hello"
        );
        assert!(t.path("data/Trash/files/dir/inner").exists());
        let info = read_info(&t, "report 1.txt");
        let encoded = url_encode(file.as_os_str().as_bytes());
        assert!(info.starts_with(&format!("[Trash Info]\nPath={encoded}\nDeletionDate=")));
        assert!(encoded.ends_with("/report%201.txt"));
        let date = info
            .lines()
            .nth(2)
            .unwrap()
            .trim_start_matches("DeletionDate=");
        assert_eq!(date.len(), 19, "{date}");
        assert_eq!(&date[10..11], "T");
        let mode = fs::metadata(t.path("data/Trash"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn same_name_gets_a_unique_trash_name() {
        let t = TestDir::new();
        let trash = Trash::new(t.path("data"));
        for content in [b"one", b"two"] {
            t.write("a/same.txt", content);
            trash.put(t.checked(&t.path("a/same.txt"))).unwrap();
        }
        assert_eq!(
            fs::read(t.path("data/Trash/files/same.txt")).unwrap(),
            b"one"
        );
        assert_eq!(
            fs::read(t.path("data/Trash/files/same.txt.2")).unwrap(),
            b"two"
        );
        assert!(read_info(&t, "same.txt.2").contains("/a/same.txt\n"));
    }

    #[test]
    fn symlink_is_trashed_as_link_target_untouched() {
        let t = TestDir::new();
        let trash = Trash::new(t.path("data"));
        t.write("target/keep.txt", b"keep");
        symlink(t.path("target"), t.path("link")).unwrap();
        trash.put(t.checked(&t.path("link"))).unwrap();
        let moved = t.path("data/Trash/files/link");
        assert!(fs::symlink_metadata(&moved).unwrap().is_symlink());
        assert_eq!(fs::read(t.path("target/keep.txt")).unwrap(), b"keep");
    }

    #[test]
    fn failure_leaves_item_and_no_info() {
        let t = TestDir::new();
        let trash = Trash::new(t.path("data"));
        assert!(trash.put(t.checked(&t.path("missing"))).is_err());
        if !rustix::process::geteuid().is_root() {
            t.write("ro/file", b"x");
            fs::set_permissions(t.path("ro"), fs::Permissions::from_mode(0o500)).unwrap();
            let err = trash.put(t.checked(&t.path("ro/file"))).unwrap_err();
            fs::set_permissions(t.path("ro"), fs::Permissions::from_mode(0o700)).unwrap();
            assert!(err.contains("moving failed"), "{err}");
            assert!(t.path("ro/file").exists());
            let infos = fs::read_dir(t.path("data/Trash/info")).unwrap().count();
            assert_eq!(infos, 0, "info file was cleaned up");
        }
    }

    #[test]
    fn topdir_trash_is_private_and_not_a_symlink() {
        let t = TestDir::new();
        let uid = rustix::process::getuid().as_raw();
        let top = fsops::open_dir_strict(&t.path("")).unwrap();
        topdir_trash(&top, uid).unwrap();
        let dir = t.path(&format!(".Trash-{uid}"));
        let meta = fs::symlink_metadata(&dir).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);

        // A symlink planted as .Trash-$uid is refused, not followed.
        let t2 = TestDir::new();
        fs::create_dir(t2.path("elsewhere")).unwrap();
        symlink(t2.path("elsewhere"), t2.path(&format!(".Trash-{uid}"))).unwrap();
        let top2 = fsops::open_dir_strict(&t2.path("")).unwrap();
        assert!(topdir_trash(&top2, uid).is_err());
    }

    #[test]
    fn shared_sticky_trash_is_used_when_valid() {
        let t = TestDir::new();
        let uid = rustix::process::getuid().as_raw();
        fs::create_dir(t.path(".Trash")).unwrap();
        fs::set_permissions(t.path(".Trash"), fs::Permissions::from_mode(0o1777)).unwrap();
        let top = fsops::open_dir_strict(&t.path("")).unwrap();
        topdir_trash(&top, uid).unwrap();
        assert!(t.path(&format!(".Trash/{uid}")).is_dir());
        assert!(!t.path(&format!(".Trash-{uid}")).exists());
    }

    #[test]
    fn encoding_and_paths() {
        assert_eq!(url_encode(b"/a b/c%d/\xff"), "/a%20b/c%25d/%FF");
        assert_eq!(url_encode("/日".as_bytes()), "/%E6%97%A5");
        assert_eq!(
            Trash::data_home(None, Some("/home/me".into())),
            Some(PathBuf::from("/home/me/.local/share"))
        );
        assert_eq!(
            Trash::data_home(Some("/x".into()), Some("/home/me".into())),
            Some(PathBuf::from("/x"))
        );
        assert_eq!(Trash::data_home(Some("rel".into()), None), None);
        assert_eq!(trimmed_base(&[b'a'; 300]).len(), 200);
    }
}

#[cfg(test)]
mod stray_tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::time::{Duration, SystemTime};

    fn age(path: &Path, secs: u64) {
        let f = std::fs::File::options().write(true).open(path).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(secs))
            .unwrap();
    }

    fn log(t: &TestDir, dry_run: bool) -> Log {
        Log::open(&t.path("state/log"), dry_run).unwrap()
    }

    #[test]
    fn only_old_regular_info_files_without_an_item_go() {
        let t = TestDir::new();
        let trash = Trash::new(t.path("data"));
        let info = |n: &str| t.path(&format!("data/Trash/info/{n}"));
        for n in ["old", "fresh", "kept"] {
            t.write(&format!("data/Trash/info/{n}.trashinfo"), b"[Trash Info]\n");
        }
        t.write("data/Trash/files/kept", b"item");
        age(&info("old.trashinfo"), 3600);
        age(&info("kept.trashinfo"), 3600);
        std::os::unix::fs::symlink("/etc/passwd", info("link.trashinfo")).unwrap();
        std::fs::create_dir(info("dir.trashinfo")).unwrap();
        t.write("data/Trash/info/notes.txt", b"");
        let refused = |name: &str| {
            trash
                .drop_stray_info(&log(&t, false), &info(name))
                .unwrap_err()
        };
        assert!(refused("fresh.trashinfo").contains("less than a minute"));
        assert!(refused("kept.trashinfo").contains("its item is in the trash"));
        assert!(refused("link.trashinfo").contains("not a regular file"));
        assert!(refused("dir.trashinfo").contains("not a regular file"));
        assert_eq!(refused("notes.txt"), "not a .trashinfo file");
        assert_eq!(refused(".trashinfo"), "not a .trashinfo file");
        // Outside a real trash folder: never.
        t.write("other/info/x.trashinfo", b"");
        age(&t.path("other/info/x.trashinfo"), 3600);
        let e = trash.drop_stray_info(&log(&t, false), &t.path("other/info/x.trashinfo"));
        assert!(e.unwrap_err().contains("is not a trash folder"));
        assert!(t.path("other/info/x.trashinfo").exists());
        // The log cannot be written: nothing removed.
        let full = Log::open(Path::new("/dev/full"), false).unwrap();
        assert!(
            trash
                .drop_stray_info(&full, &info("old.trashinfo"))
                .unwrap_err()
                .contains("action log")
        );
        // Dry-run: logged only.
        assert_eq!(
            trash.drop_stray_info(&log(&t, true), &info("old.trashinfo")),
            Ok(Done::DryRun)
        );
        assert!(info("old.trashinfo").exists());
        assert_eq!(
            trash.drop_stray_info(&log(&t, false), &info("old.trashinfo")),
            Ok(Done::Done)
        );
        assert!(!info("old.trashinfo").exists());
        for n in [
            "fresh.trashinfo",
            "kept.trashinfo",
            "link.trashinfo",
            "dir.trashinfo",
            "notes.txt",
        ] {
            assert!(
                std::fs::symlink_metadata(info(n)).is_ok(),
                "{n} was touched"
            );
        }
        let text = std::fs::read_to_string(t.path("state/log")).unwrap();
        let ours: Vec<&str> = text.lines().filter(|l| l.contains("DROPINFO")).collect();
        assert_eq!(ours.len(), 4, "{text}");
        assert!(
            ours[0].contains("DRY-RUN DROPINFO PLAN") && ours[1].contains("DRY-RUN DROPINFO OK")
        );
        assert!(ours[2].contains(" DROPINFO PLAN") && ours[3].contains(" DROPINFO OK"));
    }
}
