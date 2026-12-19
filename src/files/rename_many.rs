//! `r` with two or more marked items of one folder: rename them all at
//! once. A text is found in each name and replaced (`{n}` in the
//! replacement numbers the renamed items in the order shown). A preview
//! lists every old -> new name first; if one line cannot be done, nothing
//! can. The renames themselves are a move job within the folder (see
//! [`crate::storage::actions::confirm_renames`]), so they get the guard,
//! the log, never overwriting, the dry run and `u` like every move.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::Arc;

use rustix::fs::{StatxFlags, statx};

use crate::core::delete::{STAMP_MASK, Stamp};
use crate::core::fsops::{self, NOFOLLOW};
use crate::core::names;
use crate::core::safety::Guard;
use crate::ui::display_name;

/// Most items renamed at once (as for the clipboard).
pub const LIMIT: usize = crate::files::clip::LIMIT;

/// The two fields of the prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Find,
    Replace,
}

/// The prompt: what to rename and the typed find / replace text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    /// The folder that holds every item.
    pub dir: PathBuf,
    /// Names in the order shown, and their rows in the listing.
    pub names: Vec<Arc<[u8]>>,
    pub rows: Vec<u32>,
    pub find: String,
    pub replace: String,
    pub field: Field,
    /// Why the last Enter was not accepted.
    pub error: Option<String>,
}

/// One line of the preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub old: Arc<[u8]>,
    /// `None`: the name does not change (left as it is).
    pub new: Option<Vec<u8>>,
    /// Why this rename cannot be done.
    pub why: Option<String>,
    /// The item as it was at the preview (the engine checks it again).
    pub stamp: Option<Stamp>,
    pub row: u32,
}

pub struct Preview {
    pub batch: Batch,
    pub lines: Vec<Line>,
    pub selected: usize,
    /// Lines that get a new name, and lines that cannot.
    pub changes: usize,
    pub refused: usize,
}

impl Preview {
    /// `y` may start: something changes and nothing is refused.
    pub fn ready(&self) -> bool {
        self.changes > 0 && self.refused == 0
    }

    pub fn move_by(&mut self, delta: isize) {
        let last = self.lines.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
    }
}

/// The new name of each of `names` (`None` = unchanged): every `find` is
/// replaced by `replace`, whose `{n}` becomes 1, 2, ... in the order of
/// the names that change, padded to the same width (`01`..`12`).
pub fn new_names(names: &[Arc<[u8]>], find: &str, replace: &str) -> Vec<Option<Vec<u8>>> {
    let find = find.as_bytes();
    if find.is_empty() {
        return vec![None; names.len()];
    }
    let hits = names.iter().filter(|n| contains(n, find)).count();
    let width = hits.to_string().len();
    let mut n = 0;
    names
        .iter()
        .map(|name| {
            if !contains(name, find) {
                return None;
            }
            n += 1;
            let with = replace.replace("{n}", &format!("{n:0width$}"));
            let new = replace_all(name, find, with.as_bytes());
            (new != **name).then_some(new)
        })
        .collect()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn replace_all(hay: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if hay[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    out
}

/// Check every line now: the item is still there, the new name is valid,
/// used once, free in the folder (or the item itself with one name, when
/// only the case changes on a folder that ignores case) and the guard
/// allows it.
pub fn preview(batch: Batch, guard: &io::Result<Guard>) -> Preview {
    let new = new_names(&batch.names, &batch.find, &batch.replace);
    let fd = fsops::open_dir_strict(&batch.dir).ok();
    let stamp = |name: &[u8]| {
        let fd = fd.as_ref()?;
        Stamp::of(&statx(fd, OsStr::from_bytes(name), NOFOLLOW, STAMP_MASK).ok()?)
    };
    // Names of the item: with one, a new spelling that finds the same inode
    // is that very entry (a folder that ignores case), not a hard link.
    let links = |name: &[u8]| {
        let fd = fd.as_ref()?;
        let st = statx(fd, OsStr::from_bytes(name), NOFOLLOW, StatxFlags::NLINK).ok()?;
        StatxFlags::from_bits_retain(st.stx_mask)
            .contains(StatxFlags::NLINK)
            .then_some(st.stx_nlink)
    };
    let mut users: HashMap<&[u8], Vec<usize>> = HashMap::new();
    for (i, n) in new.iter().enumerate() {
        if let Some(n) = n {
            users.entry(n).or_default().push(i);
        }
    }
    let lines: Vec<Line> = batch
        .names
        .iter()
        .zip(&new)
        .zip(&batch.rows)
        .enumerate()
        .map(|(i, ((old, new), &row))| {
            let now = stamp(old);
            let why = new.as_deref().and_then(|n| {
                let name = std::str::from_utf8(n);
                let other = users[n].iter().find(|&&j| j != i);
                Some(if now.is_none() {
                    "it is gone or cannot be read".to_owned()
                } else if name.is_err() {
                    "the new name is not valid UTF-8".to_owned()
                } else if let Err(e) = names::check(name.unwrap_or_default()) {
                    e.to_string()
                } else if let Some(&j) = other {
                    format!("same new name as {}", display_name(&batch.names[j]))
                } else if stamp(n).is_some_and(|there| {
                    !(names::only_case(old, n)
                        && now.is_some_and(|s| (s.dev, s.ino) == (there.dev, there.ino))
                        && links(old) == Some(1))
                }) {
                    format!("{} already exists", display_name(n))
                } else {
                    match guard {
                        Err(e) => format!("safety check not available: {e}"),
                        Ok(g) => match g.check(&batch.dir.join(OsStr::from_bytes(old))) {
                            Err(r) => r.to_string(),
                            Ok(_) => return None,
                        },
                    }
                })
            });
            Line {
                old: Arc::clone(old),
                new: new.clone(),
                why,
                stamp: now,
                row,
            }
        })
        .collect();
    let changes = lines.iter().filter(|l| l.new.is_some()).count();
    let refused = lines.iter().filter(|l| l.why.is_some()).count();
    // Start at the first refused line: that is what needs a look.
    let selected = lines.iter().position(|l| l.why.is_some()).unwrap_or(0);
    Preview {
        batch,
        lines,
        selected,
        changes,
        refused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    fn names(list: &[&str]) -> Vec<Arc<[u8]>> {
        list.iter().map(|n| Arc::from(n.as_bytes())).collect()
    }

    fn batch(t: &TestDir, list: &[&str], find: &str, replace: &str) -> Batch {
        Batch {
            dir: t.path("d"),
            names: names(list),
            rows: (0..list.len() as u32).collect(),
            find: find.to_owned(),
            replace: replace.to_owned(),
            field: Field::Find,
            error: None,
        }
    }

    fn text(new: &[Option<Vec<u8>>]) -> Vec<Option<String>> {
        new.iter()
            .map(|n| n.as_ref().map(|n| String::from_utf8_lossy(n).into_owned()))
            .collect()
    }

    #[test]
    fn find_and_replace_with_numbers_in_the_order_given() {
        let list = names(&["IMG_a.jpg", "notes.txt", "IMG_b.jpg", "IMG_IMG.jpg"]);
        assert_eq!(
            text(&new_names(&list, "IMG_", "photo ")),
            [
                Some("photo a.jpg".into()),
                None,
                Some("photo b.jpg".into()),
                Some("photo IMG.jpg".into())
            ]
        );
        assert_eq!(
            text(&new_names(&list, "IMG_", "{n}-")),
            [
                Some("1-a.jpg".into()),
                None,
                Some("2-b.jpg".into()),
                Some("3-IMG.jpg".into())
            ]
        );
        // Padded to the width of the count; another order, other numbers.
        let many: Vec<Arc<[u8]>> = (0..12)
            .map(|i| Arc::from(format!("x{i:02}").as_bytes()))
            .collect();
        let new = text(&new_names(&many, "x", "{n}_"));
        assert_eq!(
            (new[0].as_deref(), new[11].as_deref()),
            (Some("01_00"), Some("12_11"))
        );
        let rev: Vec<Arc<[u8]>> = many.iter().rev().cloned().collect();
        let new = text(&new_names(&rev, "x", "{n}_"));
        assert_eq!(
            (new[0].as_deref(), new[11].as_deref()),
            (Some("01_11"), Some("12_00"))
        );
        // Same text again, or nothing to find: nothing changes.
        assert_eq!(
            text(&new_names(&list, "IMG", "IMG")),
            [None, None, None, None]
        );
        assert_eq!(text(&new_names(&list, "", "x")), [None, None, None, None]);
        // Raw bytes: a name that is not UTF-8 keeps its other bytes.
        let raw: Vec<Arc<[u8]>> = vec![Arc::from(&b"a\xff.txt"[..])];
        assert_eq!(
            new_names(&raw, ".txt", ".md")[0].as_deref(),
            Some(&b"a\xff.md"[..])
        );
    }

    #[test]
    fn the_preview_refuses_clashes_taken_names_and_bad_names() {
        let t = TestDir::new();
        for n in [
            "a1.txt", "a2.txt", "ab.txt", "abab.txt", "b.txt", "taken.md", "A.TXT",
        ] {
            t.write(&format!("d/{n}"), b"x");
        }
        std::fs::write(t.path("d").join(OsStr::from_bytes(b"r\xff.txt")), b"x").unwrap();
        std::fs::hard_link(t.path("d/b.txt"), t.path("d/B.md")).unwrap();
        let guard = Ok(Guard::new(&t.path("home"), vec![]));
        let why = |p: &Preview| p.lines.iter().map(|l| l.why.clone()).collect::<Vec<_>>();
        let p = preview(batch(&t, &["a1.txt", "a2.txt"], "a", "c"), &guard);
        assert!(
            p.ready() && (p.changes, p.refused) == (2, 0),
            "{:?}",
            p.lines
        );
        assert_eq!(p.lines[0].stamp, Stamp::now(&t.path("d/a1.txt")));
        // Onto a name that is there (also another item: no swaps, no chains).
        let p = preview(batch(&t, &["a1.txt", "a2.txt"], "1", "2"), &guard);
        assert_eq!(why(&p), [Some("a2.txt already exists".into()), None]);
        assert!(!p.ready() && p.changes == 1);
        let p = preview(batch(&t, &["a1.txt"], "a1.txt", "taken.md"), &guard);
        assert_eq!(why(&p), [Some("taken.md already exists".into())]);
        // Two items, one new name: both lines say so.
        let p = preview(batch(&t, &["ab.txt", "abab.txt"], "ab", ""), &guard);
        assert_eq!(
            why(&p),
            [
                Some("same new name as abab.txt".into()),
                Some("same new name as ab.txt".into())
            ]
        );
        // Bad names, a name that is not UTF-8, an item that is gone.
        let p = preview(batch(&t, &["a1.txt", "a2.txt"], ".txt", "/x"), &guard);
        assert_eq!(p.lines[0].why.as_deref(), Some("a name cannot contain '/'"));
        let p = preview(batch(&t, &["a1.txt"], "a1.txt", ".."), &guard);
        assert_eq!(
            p.lines[0].why.as_deref(),
            Some("'.' and '..' are not allowed")
        );
        let raw = Batch {
            names: vec![Arc::from(&b"r\xff.txt"[..])],
            ..batch(&t, &["x"], ".txt", ".md")
        };
        let p = preview(raw, &guard);
        assert_eq!(
            p.lines[0].why.as_deref(),
            Some("the new name is not valid UTF-8")
        );
        let p = preview(batch(&t, &["a1.txt", "gone.txt"], "txt", "md"), &guard);
        assert_eq!(
            p.lines[1].why.as_deref(),
            Some("it is gone or cannot be read")
        );
        // Only the case changes: fine. A hard link under the new name is
        // another entry, even when it is the same file.
        let p = preview(batch(&t, &["A.TXT"], "A.TXT", "a.txt"), &guard);
        assert!(p.ready(), "{:?}", p.lines);
        let p = preview(batch(&t, &["b.txt"], "b.txt", "B.md"), &guard);
        assert_eq!(p.lines[0].why.as_deref(), Some("B.md already exists"));
        // Unchanged names are left out, not refused.
        let p = preview(batch(&t, &["a1.txt", "b.txt"], "a", "c"), &guard);
        assert!(p.ready() && p.changes == 1 && p.lines[1].new.is_none());
        // The guard refuses (a protected tree).
        let mut g = Guard::new(&t.path("home"), vec![]);
        g.protect_tree(&t.path("d"));
        let narrow = Ok(g);
        let p = preview(batch(&t, &["a1.txt", "a2.txt"], "a", "c"), &narrow);
        assert!(!p.ready() && p.refused == 2, "{:?}", p.lines);
    }

    #[test]
    fn a_case_only_rename_onto_a_hard_link_is_refused_in_the_preview() {
        // Only the case differs and it is the same inode: on a folder that
        // keeps case that is a hard link (two names), never the item itself.
        let t = TestDir::new();
        t.write("d/h.txt", b"h");
        t.write("d/k.txt", b"k");
        std::fs::hard_link(t.path("d/h.txt"), t.path("d/H.txt")).unwrap();
        let guard = Ok(Guard::new(&t.path("home"), vec![]));
        let p = preview(batch(&t, &["h.txt"], "h.txt", "H.txt"), &guard);
        assert_eq!(p.lines[0].why.as_deref(), Some("H.txt already exists"));
        assert!(!p.ready());
        // One name and nothing under the new spelling: fine.
        let p = preview(batch(&t, &["k.txt"], "k.txt", "K.txt"), &guard);
        assert!(p.ready(), "{:?}", p.lines);
    }
}
