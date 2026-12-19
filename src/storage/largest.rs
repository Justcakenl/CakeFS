//! The largest files of a scan (`L`): one pass over the whole tree keeps the
//! [`TOP`] biggest files; a file below a deleted folder does not count.
//! Only reads the tree.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::storage::tree::{Kind, NO_PARENT, ROOT, Tree, flag};

/// How many files the list shows.
pub const TOP: usize = 100;

pub struct Row {
    pub node: u32,
    pub size: u64,
    /// The full path, as bytes.
    pub path: Vec<u8>,
}

pub struct Largest {
    /// Biggest first.
    pub rows: Vec<Row>,
    pub selected: usize,
    /// The scanned folder.
    pub root: Vec<u8>,
    /// Feedback shown in the list (e.g. "copied").
    pub note: Option<String>,
}

impl Largest {
    /// The list for `tree` (the scan must be done).
    pub fn open(tree: &Tree) -> Largest {
        Largest {
            rows: largest(tree, TOP)
                .into_iter()
                .map(|(size, node)| Row {
                    node,
                    size,
                    path: tree.path(node),
                })
                .collect(),
            selected: 0,
            root: tree.name(ROOT).to_vec(),
            note: None,
        }
    }

    pub fn selected_row(&self) -> Option<&Row> {
        self.rows.get(self.selected)
    }

    pub fn move_by(&mut self, delta: isize) {
        let last = self.rows.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
    }
}

/// The `n` largest files of `tree`, biggest first (equal sizes: the lower
/// node first). One pass; a file is compared with the smallest kept one
/// before anything else is done with it.
pub fn largest(tree: &Tree, n: usize) -> Vec<(u64, u32)> {
    if n == 0 {
        return Vec::new();
    }
    let mut heap: BinaryHeap<Reverse<(u64, Reverse<u32>)>> = BinaryHeap::with_capacity(n + 1);
    // The smallest size kept, once `n` are kept (0 before).
    let mut min = 0;
    let mut full = false;
    for i in 0..tree.len() {
        let node = tree.node(i);
        let size = node.size;
        if node.kind != Kind::File || node.flags & flag::DELETED != 0 || (full && size <= min) {
            continue;
        }
        if deleted_above(tree, i) {
            continue;
        }
        heap.push(Reverse((size, Reverse(i))));
        if heap.len() > n {
            heap.pop();
        }
        full = heap.len() == n;
        if full {
            min = heap.peek().map_or(0, |Reverse((s, _))| *s);
        }
    }
    let mut top: Vec<(u64, u32)> = heap
        .into_iter()
        .map(|Reverse((size, Reverse(i)))| (size, i))
        .collect();
    top.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    top
}

/// A folder above node `i` was deleted (or moved away) by the user.
fn deleted_above(tree: &Tree, i: u32) -> bool {
    let mut p = tree.node(i).parent;
    while p != NO_PARENT {
        let node = tree.node(p);
        if node.flags & flag::DELETED != 0 {
            return true;
        }
        p = node.parent;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::tree::NewNode;

    fn file(size: u64) -> NewNode {
        NewNode {
            size,
            mtime: 0,
            kind: Kind::File,
            flags: 0,
        }
    }

    fn of(kind: Kind, size: u64) -> NewNode {
        NewNode { kind, ..file(size) }
    }

    /// root: a/ (150 files of 1..=150 KiB), big.iso (1 GiB), gone/ (deleted,
    /// holds a 2 GiB file), link (a symlink "of" 5 GiB), sub/ (a folder of
    /// 3 GiB in total).
    fn tree() -> (Tree, u32) {
        let mut t = Tree::new(b"/data", 0, 0);
        let first = t.push_children(
            ROOT,
            &[
                of(Kind::Dir, 0),
                file(1 << 30),
                of(Kind::Dir, 0),
                of(Kind::Symlink, 5 << 30),
                of(Kind::Dir, 0),
            ],
            [&b"a"[..], b"big.iso", b"gone", b"link", b"sub"],
        );
        let sizes: Vec<NewNode> = (1..=150).map(|k| file(k << 10)).collect();
        let names: Vec<Vec<u8>> = (1..=150).map(|k| format!("f{k}").into_bytes()).collect();
        t.push_children(first, &sizes, names.iter().map(Vec::as_slice));
        t.push_children(first + 2, &[file(2 << 30)], [&b"huge.img"[..]]);
        t.push_children(first + 4, &[file(3 << 30)], [&b"vm.qcow2"[..]]);
        t.remove(first + 2);
        (t, first)
    }

    #[test]
    fn the_biggest_files_of_the_whole_tree_come_first() {
        let (t, first) = tree();
        let top = largest(&t, TOP);
        assert_eq!(top.len(), TOP);
        let sizes: Vec<u64> = top.iter().map(|r| r.0).collect();
        assert_eq!(&sizes[..2], &[3 << 30, 1 << 30], "vm.qcow2, big.iso");
        // Then the 98 biggest of a/: 150 KiB down to 53 KiB.
        assert_eq!(sizes[2], 150 << 10);
        assert_eq!(sizes[99], 53 << 10);
        assert!(sizes.windows(2).all(|w| w[0] >= w[1]));
        // Never a folder, a symlink or a file below a deleted folder.
        let names: Vec<&[u8]> = top.iter().map(|r| t.name(r.1)).collect();
        assert!(!names.contains(&&b"huge.img"[..]) && !names.contains(&&b"link"[..]));
        assert!(top.iter().all(|r| t.node(r.1).kind == Kind::File));
        // A deleted file itself is gone from the list too.
        let mut t = t;
        t.remove(first + 1);
        let top = largest(&t, 3);
        assert_eq!(
            top.iter().map(|r| r.0).collect::<Vec<_>>(),
            [3 << 30, 150 << 10, 149 << 10]
        );
        assert!(largest(&t, 0).is_empty());
    }

    #[test]
    fn the_list_has_full_paths_and_moves_within_its_rows() {
        let (t, _) = tree();
        let mut l = Largest::open(&t);
        assert_eq!(l.root, b"/data");
        assert_eq!(l.rows[0].path, b"/data/sub/vm.qcow2");
        assert_eq!(l.rows[1].path, b"/data/big.iso");
        l.move_by(-1);
        assert_eq!(l.selected, 0);
        l.move_by(isize::MAX);
        assert_eq!(l.selected, TOP - 1);
        assert_eq!(l.selected_row().unwrap().size, 53 << 10);
    }
}
