//! Trash view: what is in the trash folders (the home trash and the ones
//! on other disks), read like a folder: names from `getdents64`, sorted by
//! name, never recursive, never through a symlink. The `.trashinfo` (where
//! an item came from, when) and the size are read only for rows that are
//! shown. A missing, broken or hostile `.trashinfo` shows as "unknown
//! origin"; such a row cannot be restored, only deleted.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustix::fs::statx;

use crate::core::delete::Target;
use crate::core::fsops::{self, NOFOLLOW, STAT_MASK};
use crate::core::log::Action;
use crate::core::mounts::Mount;
use crate::core::trash::{self, Origin, Trash, TrashRoot};
use crate::files::dir::{self, Kind};
use crate::ui::display_name;

/// One trash folder, with `files` and `info` open.
pub struct Root {
    pub root: PathBuf,
    topdir: Option<PathBuf>,
    files: OwnedFd,
    info: OwnedFd,
}

/// What the `.trashinfo` of a row says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Info {
    Unread,
    Known(Origin),
    /// Missing, broken or hostile (the reason).
    Unknown(String),
}

pub struct Row {
    /// Index in [`TrashView::roots`].
    pub root: u16,
    pub name: Arc<[u8]>,
    pub kind: Kind,
    pub marked: bool,
    pub info: Info,
    /// (device, inode, size) of the item itself; `None` = not read yet,
    /// or gone.
    pub stat: Option<(u64, u64, u64)>,
}

pub struct TrashView {
    pub roots: Vec<Root>,
    pub rows: Vec<Row>,
    /// Cursor row.
    pub selected: usize,
    /// First shown row (kept by the drawing code).
    pub offset: usize,
    /// Rows per page (set by the drawing code).
    pub page: usize,
    /// Trash folders that could not be read.
    pub errors: Vec<String>,
    /// `<trash>/info/NAME.trashinfo` files without `<trash>/files/NAME`.
    pub strays: Vec<PathBuf>,
}

/// Mount points that can hold a `$topdir` trash: block-device disks and
/// tmpfs. Network file systems are left out (they can hang).
pub fn mount_points(mounts: &[Mount]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for m in mounts {
        let disk = m.source.starts_with("/dev/") && m.fstype != "squashfs";
        if (disk || m.fstype == "tmpfs") && !out.contains(&m.mount_point) {
            out.push(m.mount_point.clone());
        }
    }
    out
}

impl TrashView {
    pub fn open(trash: &Trash, mount_points: &[PathBuf]) -> TrashView {
        TrashView::of(trash.roots(mount_points))
    }

    /// Read the item names of every trash in `found`, sorted by name.
    pub fn of(found: Vec<TrashRoot>) -> TrashView {
        let mut v = TrashView {
            roots: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            offset: 0,
            page: 10,
            errors: Vec::new(),
            strays: Vec::new(),
        };
        for r in found.into_iter().take(usize::from(u16::MAX)) {
            let read = fsops::open_dir_strict(&r.root.join("files")).and_then(|files| {
                let info = fsops::open_dir_strict(&r.root.join("info"))?;
                let entries = dir::read(&files)?;
                Ok((files, info, entries))
            });
            let (files, info, entries) = match read {
                Ok(x) => x,
                Err(e) => {
                    v.errors.push(format!("{}: {e}", r.root.display()));
                    continue;
                }
            };
            let n = v.roots.len() as u16;
            let items: HashSet<&[u8]> = entries.iter().map(|e| &*e.name).collect();
            let infos = fsops::list_names(&info).unwrap_or_default();
            v.strays.extend(infos.iter().filter_map(|i| {
                let stored = i.as_bytes().strip_suffix(b".trashinfo")?;
                (!stored.is_empty() && !items.contains(stored)).then(|| r.root.join("info").join(i))
            }));
            v.rows.extend(entries.into_iter().map(|e| Row {
                root: n,
                name: e.name,
                kind: e.kind,
                marked: false,
                info: Info::Unread,
                stat: None,
            }));
            v.roots.push(Root {
                root: r.root,
                topdir: r.topdir,
                files,
                info,
            });
        }
        v.rows
            .sort_by(|a, b| dir::name_cmp(&a.name, &b.name).then(a.root.cmp(&b.root)));
        v
    }

    /// Where row `i` is: `<trash>/files/NAME`.
    pub fn path(&self, i: usize) -> PathBuf {
        let r = &self.rows[i];
        self.roots[usize::from(r.root)]
            .root
            .join("files")
            .join(OsStr::from_bytes(&r.name))
    }

    /// Read the inode and size of row `i` (once).
    fn stat(&mut self, i: usize) {
        let row = &mut self.rows[i];
        if row.stat.is_none() {
            let root = &self.roots[usize::from(row.root)];
            row.stat = statx(
                &root.files,
                OsStr::from_bytes(&row.name),
                NOFOLLOW,
                STAT_MASK,
            )
            .ok()
            .map(|st| (fsops::dev(&st), st.stx_ino, st.stx_size));
        }
    }

    /// Read the `.trashinfo` and the inode of row `i` (once).
    pub fn load(&mut self, i: usize) {
        self.stat(i);
        let row = &mut self.rows[i];
        if row.info != Info::Unread {
            return;
        }
        let root = &self.roots[usize::from(row.root)];
        let name = OsStr::from_bytes(&row.name);
        row.info = match trash::origin(&root.info, name, root.topdir.as_deref()) {
            Ok(o) => Info::Known(o),
            Err(e) => Info::Unknown(
                e.trim_start_matches("trash info: ")
                    .trim_end_matches("; nothing was restored")
                    .to_owned(),
            ),
        };
    }

    /// Rows to act on: every row with `all`, else the marked ones, else
    /// the selected one.
    fn chosen(&self, all: bool) -> Vec<usize> {
        let every = 0..self.rows.len();
        if all {
            return every.collect();
        }
        let marked: Vec<usize> = every.filter(|&i| self.rows[i].marked).collect();
        if !marked.is_empty() || self.rows.is_empty() {
            return marked;
        }
        vec![self.selected.min(self.rows.len() - 1)]
    }

    /// The targets of `R` (`Restore`) or `D`/`E` (`Empty`), with their row
    /// numbers, and the rows that cannot be done with the reason. Each
    /// target carries the (device, inode) read here: the engine refuses
    /// an item that was swapped since.
    pub fn targets(&mut self, action: Action, all: bool) -> (Vec<(u32, Target)>, Vec<String>) {
        let (mut items, mut refused) = (Vec::new(), Vec::new());
        for i in self.chosen(all) {
            if action == Action::Restore {
                self.load(i);
            } else {
                self.stat(i);
            }
            let r = &self.rows[i];
            let name = display_name(&r.name);
            let Some((dev, ino, size)) = r.stat else {
                refused.push(format!("{name}: no longer in the trash"));
                continue;
            };
            let mut t = Target {
                path: self.path(i),
                size: if r.kind == Kind::File { size } else { 0 },
                entries: 0,
                name: None,
                to_dir: None,
                ident: Some((dev, ino)),
                stamp: None,
                keep: Vec::new(),
            };
            if action == Action::Restore {
                let Info::Known(o) = &r.info else {
                    refused.push(format!("{name}: unknown origin; cannot be restored"));
                    continue;
                };
                let (Some(dir), Some(old)) = (o.path.parent(), o.path.file_name()) else {
                    refused.push(format!("{name}: unknown origin; cannot be restored"));
                    continue;
                };
                t.to_dir = Some(dir.to_path_buf());
                // Its own name unless the trash had to number it.
                if old.as_bytes() != &*r.name {
                    t.name = Some(old.to_os_string());
                }
            }
            items.push((i as u32, t));
        }
        (items, refused)
    }

    /// Items at `paths` left the trash (restored, deleted): drop their rows.
    pub fn removed(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let gone: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
        let keep: Vec<bool> = (0..self.rows.len())
            .map(|i| !gone.contains(self.path(i).as_path()))
            .collect();
        let before = keep[..self.selected.min(keep.len())]
            .iter()
            .filter(|k| !**k)
            .count();
        let mut it = keep.iter();
        self.rows.retain(|_| *it.next().unwrap_or(&true));
        self.selected = self
            .selected
            .saturating_sub(before)
            .min(self.rows.len().saturating_sub(1));
    }

    pub fn move_by(&mut self, delta: isize) -> bool {
        let before = self.selected;
        let last = self.rows.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
        self.selected != before
    }

    /// Space: toggle the mark of the selected row and move down.
    pub fn toggle_mark(&mut self) -> bool {
        let Some(r) = self.rows.get_mut(self.selected) else {
            return false;
        };
        r.marked = !r.marked;
        self.move_by(1);
        true
    }

    /// `a` / `i`: set every mark to `f(old mark)`.
    pub fn mark_all(&mut self, f: impl Fn(bool) -> bool) -> bool {
        self.rows.iter_mut().for_each(|r| r.marked = f(r.marked));
        !self.rows.is_empty()
    }

    pub fn marked(&self) -> usize {
        self.rows.iter().filter(|r| r.marked).count()
    }

    /// Info files at `paths` were removed: forget them.
    pub fn strays_removed(&mut self, paths: &[PathBuf]) {
        self.strays.retain(|s| !paths.contains(s));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// A trash item `name` with a `.trashinfo` holding `info` (none: an
    /// item without info).
    pub(crate) fn put(t: &TestDir, root: &str, name: &str, info: Option<&str>) {
        t.write(&format!("{root}/files/{name}"), name.as_bytes());
        fs::create_dir_all(t.path(&format!("{root}/info"))).unwrap();
        if let Some(info) = info {
            t.write(&format!("{root}/info/{name}.trashinfo"), info.as_bytes());
        }
    }

    pub(crate) fn info(path: &Path) -> String {
        format!(
            "[Trash Info]\nPath={}\nDeletionDate=2026-12-11T17:28:05\n",
            path.display()
        )
    }

    fn names(v: &TrashView) -> Vec<String> {
        v.rows.iter().map(|r| display_name(&r.name)).collect()
    }

    #[test]
    fn lists_every_trash_and_creates_none() {
        let t = TestDir::new();
        let uid = rustix::process::getuid().as_raw();
        put(
            &t,
            "data/Trash",
            "b.txt",
            Some(&info(&t.path("home/b.txt"))),
        );
        put(
            &t,
            &format!("disk/.Trash-{uid}"),
            "a.txt",
            Some("[Trash Info]\nPath=a.txt\n"),
        );
        put(
            &t,
            &format!("disk/.Trash/{uid}"),
            "c.txt",
            Some("[Trash Info]\nPath=c.txt\n"),
        );
        fs::set_permissions(t.path("disk/.Trash"), fs::Permissions::from_mode(0o1777)).unwrap();
        // A planted symlink as a trash is skipped; a missing one not made.
        put(
            &t,
            "elsewhere",
            "evil.txt",
            Some("[Trash Info]\nPath=evil.txt\n"),
        );
        fs::create_dir_all(t.path("disk2")).unwrap();
        symlink(t.path("elsewhere"), t.path(&format!("disk2/.Trash-{uid}"))).unwrap();
        fs::create_dir_all(t.path("disk3")).unwrap();
        let trash = Trash::new(t.path("data"));
        let mounts = [
            t.path("disk"),
            t.path("disk2"),
            t.path("disk3"),
            t.path("nowhere"),
        ];
        let mut v = TrashView::open(&trash, &mounts);
        assert_eq!(names(&v), ["a.txt", "b.txt", "c.txt"]);
        assert_eq!(fs::read_dir(t.path("disk3")).unwrap().count(), 0);
        assert!(!t.path("nowhere").exists());
        // Origin and date are read for a row when asked.
        v.load(0);
        let Info::Known(o) = &v.rows[0].info else {
            panic!("{:?}", v.rows[0].info);
        };
        assert_eq!(o.path, t.path("disk/a.txt"));
        assert_eq!(o.deleted, None);
        v.load(1);
        assert!(
            matches!(&v.rows[1].info, Info::Known(o) if o.deleted.as_deref() == Some("2026-12-11 17:28"))
        );
        // Not sticky: .Trash/$uid is not a trash.
        fs::set_permissions(t.path("disk/.Trash"), fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(names(&TrashView::open(&trash, &mounts)), ["a.txt", "b.txt"]);
        // No home trash at all: nothing is created.
        let none = Trash::new(t.path("empty-data"));
        fs::create_dir_all(t.path("empty-data")).unwrap();
        assert!(TrashView::open(&none, &[]).rows.is_empty());
        assert_eq!(fs::read_dir(t.path("empty-data")).unwrap().count(), 0);
    }

    #[test]
    fn hostile_or_missing_info_is_an_unknown_origin_and_not_restorable() {
        let t = TestDir::new();
        let home = |n: &str| info(&t.path("home").join(n));
        put(&t, "data/Trash", "good", Some(&home("good")));
        put(&t, "data/Trash", "orphan", None);
        put(
            &t,
            "data/Trash",
            "dots",
            Some("[Trash Info]\nPath=/home/%2e%2e/etc/x\n"),
        );
        put(
            &t,
            "data/Trash",
            "relative",
            Some("[Trash Info]\nPath=etc/passwd\n"),
        );
        put(
            &t,
            "data/Trash",
            "two",
            Some(&format!("{}Path=/etc/x\n", home("two"))),
        );
        put(&t, "data/Trash", "linked", None);
        symlink(
            t.path("data/Trash/info/good.trashinfo"),
            t.path("data/Trash/info/linked.trashinfo"),
        )
        .unwrap();
        let mut v = TrashView::open(&Trash::new(t.path("data")), &[]);
        assert_eq!(v.rows.len(), 6);
        v.mark_all(|_| true);
        let (items, refused) = v.targets(Action::Restore, false);
        assert_eq!(items.len(), 1, "{refused:?}");
        assert_eq!(items[0].1.to_dir.as_deref(), Some(t.path("home").as_path()));
        assert_eq!(items[0].1.name, None, "same name as in the trash");
        assert_eq!(refused.len(), 5, "{refused:?}");
        assert!(
            refused.iter().all(|r| r.contains("unknown origin")),
            "{refused:?}"
        );
        // Deleting them for good is possible.
        let (items, refused) = v.targets(Action::Empty, false);
        assert_eq!((items.len(), refused.len()), (6, 0));
        assert!(
            items
                .iter()
                .all(|(_, t)| t.ident.is_some() && t.to_dir.is_none())
        );
    }

    #[test]
    fn deletion_dates_are_shown_only_when_exact() {
        let d = |v: &str| trash::deletion_date(format!("[Trash Info]\nPath=/a\n{v}\n").as_bytes());
        assert_eq!(
            d("DeletionDate=2026-12-11T17:28:05"),
            Some("2026-12-11 17:28".into())
        );
        for bad in [
            "",
            "DeletionDate=",
            "DeletionDate=2026-12-11",
            "DeletionDate=2026-12-11 17:28:05",
            "DeletionDate=2026-13-11T17:28:05",
            "DeletionDate=2026-12-00T17:28:05",
            "DeletionDate=2026-12-11T24:00:00",
            "DeletionDate=2026-12-11T17:60:00",
            "DeletionDate=+026-12-11T17:28:05",
            "DeletionDate=2026-12-11T17:28:05Z",
            "DeletionDate=２０２6-12-11T17:28:05",
            "DeletionDate=2026-12-11T17:28:05\nDeletionDate=2026-12-11T17:28:05",
        ] {
            assert_eq!(d(bad), None, "{bad:?}");
        }
        assert_eq!(trash::deletion_date(b"\xff\xfe"), None);
    }

    #[test]
    fn marks_and_removed_rows_keep_the_cursor() {
        let t = TestDir::new();
        for n in ["a", "b", "c", "d"] {
            put(&t, "data/Trash", n, None);
        }
        let mut v = TrashView::open(&Trash::new(t.path("data")), &[]);
        v.move_by(2);
        assert!(v.toggle_mark());
        assert_eq!((v.marked(), v.selected), (1, 3));
        v.removed(&[t.path("data/Trash/files/a"), t.path("data/Trash/files/c")]);
        assert_eq!(names(&v), ["b", "d"]);
        assert_eq!(v.selected, 1);
        v.removed(&[t.path("data/Trash/files/b"), t.path("data/Trash/files/d")]);
        assert!(v.rows.is_empty());
        assert_eq!(v.targets(Action::Empty, false).0.len(), 0);
    }
}
