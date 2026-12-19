//! Reading one folder for the Files view: names and types from
//! `getdents64`, nothing else. Never recursive, never follows a symlink;
//! sizes, dates and item counts are read later and only for visible rows.

use std::cmp::Ordering;
use std::ffi::OsStr;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;

use rustix::fs::{FileType, RawDir, StatxFlags, statx};

use crate::core::fsops::{self, NOFOLLOW, STAT_MASK};

/// What a folder entry is, from the directory itself (`d_type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    Symlink,
    /// Device, fifo, socket.
    Other,
}

/// One folder entry: raw name bytes (Linux names need not be UTF-8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Shared, so a background sort can use it without copying.
    pub name: std::sync::Arc<[u8]>,
    pub kind: Kind,
}

impl Entry {
    pub fn hidden(&self) -> bool {
        self.name.first() == Some(&b'.')
    }
}

/// All entries of the open folder `dir` except `.` and `..`, unsorted.
pub fn read(dir: &OwnedFd) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    let mut buf = Vec::with_capacity(64 * 1024);
    let mut iter = RawDir::new(dir, buf.spare_capacity_mut());
    while let Some(entry) = iter.next() {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        let kind = match entry.file_type() {
            FileType::Directory => Kind::Dir,
            FileType::RegularFile => Kind::File,
            FileType::Symlink => Kind::Symlink,
            FileType::Unknown => kind_of(dir, name),
            _ => Kind::Other,
        };
        out.push(Entry {
            name: name.into(),
            kind,
        });
    }
    Ok(out)
}

/// Some file systems do not fill in `d_type`: ask the inode (no follow).
fn kind_of(dir: &OwnedFd, name: &[u8]) -> Kind {
    match statx(dir, name, NOFOLLOW, StatxFlags::TYPE) {
        Ok(st) => match FileType::from_raw_mode(st.stx_mode.into()) {
            FileType::Directory => Kind::Dir,
            FileType::RegularFile => Kind::File,
            FileType::Symlink => Kind::Symlink,
            _ => Kind::Other,
        },
        Err(_) => Kind::Other,
    }
}

/// Open folder `name` inside `parent` without following a symlink
/// (`O_NOFOLLOW|O_DIRECTORY`), and check that the opened folder is the
/// inode that was stat'ed just before (same `st_ino`, device and mount):
/// a folder swapped in between is refused.
pub fn open_child(parent: &OwnedFd, name: &[u8]) -> io::Result<OwnedFd> {
    let st = statx(parent, name, NOFOLLOW, STAT_MASK)?;
    if !fsops::is_dir(&st) {
        return Err(io::Error::other("not a folder"));
    }
    fsops::open_same_dir(parent, OsStr::from_bytes(name), &st).map_err(io::Error::other)
}

/// Number of entries in folder `name` inside `parent`, counting at most
/// `limit` (a huge folder must not stall the screen).
pub fn count(parent: &OwnedFd, name: &[u8], limit: u64) -> io::Result<u64> {
    let fd = open_child(parent, name)?;
    let mut buf = Vec::with_capacity(32 * 1024);
    let mut iter = RawDir::new(&fd, buf.spare_capacity_mut());
    let mut n = 0;
    while let Some(entry) = iter.next() {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        n += 1;
        if n >= limit {
            break;
        }
    }
    Ok(n)
}

/// Natural, ASCII case-insensitive order; equal names fall back to bytes.
pub fn name_cmp(a: &[u8], b: &[u8]) -> Ordering {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let (si, sj) = (i, j);
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let x = trim_zeros(&a[si..i]);
            let y = trim_zeros(&b[sj..j]);
            let ord = x.len().cmp(&y.len()).then_with(|| x.cmp(y));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ord = a[i].to_ascii_lowercase().cmp(&b[j].to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j)).then_with(|| a.cmp(b))
}

fn trim_zeros(d: &[u8]) -> &[u8] {
    let start = d.iter().position(|&c| c != b'0').unwrap_or(d.len());
    &d[start..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::fsops::open_dir_strict;
    use crate::testdir::TestDir;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;

    fn names(v: &[Entry]) -> Vec<&str> {
        v.iter()
            .map(|e| std::str::from_utf8(&e.name).unwrap())
            .collect()
    }

    #[test]
    fn natural_case_insensitive_order() {
        let mut v = ["b", "file10", "File2", "a", "file1", "_x", "B", "file02"];
        v.sort_by(|a, b| name_cmp(a.as_bytes(), b.as_bytes()));
        assert_eq!(
            v,
            ["_x", "a", "B", "b", "file1", "File2", "file02", "file10"]
        );
    }

    #[test]
    fn hidden_entries_start_with_a_dot() {
        let e = |n: &str| Entry {
            name: n.as_bytes().into(),
            kind: Kind::File,
        };
        assert!(e(".bashrc").hidden());
        assert!(!e("a.txt").hidden());
    }

    #[test]
    fn types_come_from_the_folder_and_links_are_not_followed() {
        let t = TestDir::new();
        t.write("root/file", b"x");
        t.write("target/inner", b"");
        symlink(t.path("target"), t.path("root/to-dir")).unwrap();
        symlink(t.path("missing"), t.path("root/broken")).unwrap();
        std::fs::create_dir(t.path("root/dir")).unwrap();
        let fd = open_dir_strict(&t.path("root")).unwrap();
        let mut v = read(&fd).unwrap();
        v.sort_by(|a, b| name_cmp(&a.name, &b.name));
        let kinds: Vec<Kind> = v.iter().map(|e| e.kind).collect();
        assert_eq!(names(&v), ["broken", "dir", "file", "to-dir"]);
        assert_eq!(kinds, [Kind::Symlink, Kind::Dir, Kind::File, Kind::Symlink]);
        assert!(open_child(&fd, b"to-dir").is_err(), "symlink not opened");
        assert!(open_child(&fd, b"broken").is_err());
        assert!(open_child(&fd, b"file").is_err(), "a file is not a folder");
        assert!(open_child(&fd, b"dir").is_ok());
    }

    #[test]
    fn unknown_type_falls_back_to_statx_without_following() {
        let t = TestDir::new();
        t.write("root/file", b"x");
        std::fs::create_dir(t.path("root/dir")).unwrap();
        symlink(t.path("root/dir"), t.path("root/link")).unwrap();
        let fd = open_dir_strict(&t.path("root")).unwrap();
        assert_eq!(kind_of(&fd, b"file"), Kind::File);
        assert_eq!(kind_of(&fd, b"dir"), Kind::Dir);
        assert_eq!(kind_of(&fd, b"link"), Kind::Symlink, "not followed");
        assert_eq!(kind_of(&fd, b"gone"), Kind::Other);
    }

    #[test]
    fn non_utf8_names_and_counts() {
        let t = TestDir::new();
        std::fs::create_dir_all(t.path("root/sub")).unwrap();
        let odd = std::ffi::OsStr::from_bytes(b"bad\xff\nname");
        std::fs::write(t.path("root/sub").join(odd), b"").unwrap();
        for i in 0..5 {
            t.write(&format!("root/sub/f{i}"), b"");
        }
        let fd = open_dir_strict(&t.path("root/sub")).unwrap();
        assert!(
            read(&fd)
                .unwrap()
                .iter()
                .any(|e| &*e.name == b"bad\xff\nname")
        );
        let root = open_dir_strict(&t.path("root")).unwrap();
        assert_eq!(count(&root, b"sub", 1000).unwrap(), 6);
        assert_eq!(count(&root, b"sub", 3).unwrap(), 3, "stops at the limit");
        assert!(count(&root, b"missing", 10).is_err());
    }
}
