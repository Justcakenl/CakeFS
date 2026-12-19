//! Compact arena tree for scan results.
//!
//! Nodes live in fixed-size chunks addressed by `u32` indices, so growing the
//! tree never copies existing nodes and wastes at most one chunk. Names are
//! raw bytes (Linux file names need not be UTF-8) in a chunked byte store.
//! The children of a directory are always one contiguous index range, and a
//! child always has a higher index than its parent. Directory sizes and item
//! counts are kept up to date while children are added, so a tree that is
//! still being scanned can be shown live.

use std::ops::Range;

/// Index of the root node.
pub const ROOT: u32 = 0;

/// `Node::parent` of the root.
pub const NO_PARENT: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    #[default]
    File,
    Dir,
    Symlink,
    /// Device, socket, fifo, or an entry that could not be stat'ed.
    Other,
}

/// `Node::flags` bits.
pub mod flag {
    /// The entry could not be read (stat, open or list failed).
    pub const ERROR: u8 = 1;
    /// Directory on another file system, skipped because of `-x`.
    pub const OTHER_FS: u8 = 2;
    /// Hard link to an inode that was already counted; size is 0.
    pub const HARDLINK_DUP: u8 = 4;
    /// Deleted or moved to the trash by the user; hidden from views.
    pub const DELETED: u8 = 8;
}

/// One file or directory. Packed to 36 bytes (4-byte alignment).
#[derive(Clone, Copy, Debug, Default)]
#[repr(C, packed(4))]
pub struct Node {
    /// Counted bytes; for directories including everything below them.
    pub size: u64,
    /// Number of descendants found so far.
    pub items: u32,
    pub parent: u32,
    pub first_child: u32,
    pub child_count: u32,
    /// Modification time in seconds since 1970 (clamped to `u32`).
    pub mtime: u32,
    name_start: u32,
    name_len: u16,
    pub kind: Kind,
    pub flags: u8,
}

/// Data for a new node; the name is passed separately.
#[derive(Clone, Copy, Debug)]
pub struct NewNode {
    pub size: u64,
    pub mtime: u32,
    pub kind: Kind,
    pub flags: u8,
}

const NODE_CHUNK_BITS: u32 = 14; // 16384 nodes = 512 KiB per chunk
const NODE_CHUNK: usize = 1 << NODE_CHUNK_BITS;
const NAME_CHUNK_BITS: u32 = 20; // 1 MiB per chunk
const NAME_CHUNK: usize = 1 << NAME_CHUNK_BITS;

#[derive(Default)]
pub struct Tree {
    nodes: Vec<Box<[Node]>>,
    len: u32,
    names: Vec<Vec<u8>>,
}

impl Tree {
    /// New tree with only a root directory. `name` is the full root path.
    pub fn new(root_name: &[u8], root_size: u64, root_mtime: u32) -> Self {
        let mut tree = Tree::default();
        let (name_start, name_len) = tree.push_name(root_name);
        tree.push_node(Node {
            size: root_size,
            mtime: root_mtime,
            parent: NO_PARENT,
            name_start,
            name_len,
            kind: Kind::Dir,
            ..Node::default()
        });
        tree
    }

    pub fn len(&self) -> u32 {
        self.len
    }

    pub fn node(&self, i: u32) -> &Node {
        &self.nodes[(i >> NODE_CHUNK_BITS) as usize][i as usize & (NODE_CHUNK - 1)]
    }

    pub fn node_mut(&mut self, i: u32) -> &mut Node {
        &mut self.nodes[(i >> NODE_CHUNK_BITS) as usize][i as usize & (NODE_CHUNK - 1)]
    }

    pub fn name(&self, i: u32) -> &[u8] {
        let n = self.node(i);
        let chunk = &self.names[(n.name_start >> NAME_CHUNK_BITS) as usize];
        let start = n.name_start as usize & (NAME_CHUNK - 1);
        &chunk[start..start + n.name_len as usize]
    }

    pub fn children(&self, i: u32) -> Range<u32> {
        let n = self.node(i);
        n.first_child..n.first_child + n.child_count
    }

    /// Append the children of `parent` as one contiguous range and return the
    /// index of the first one. `names` yields one name per entry of `nodes`.
    /// Must be called at most once per parent. Adds their sizes and count to
    /// `parent` and all its ancestors.
    pub fn push_children<'a>(
        &mut self,
        parent: u32,
        nodes: &[NewNode],
        names: impl IntoIterator<Item = &'a [u8]>,
    ) -> u32 {
        let first = self.len;
        for (new, name) in nodes.iter().zip(names) {
            let (name_start, name_len) = self.push_name(name);
            self.push_node(Node {
                size: new.size,
                mtime: new.mtime,
                parent,
                name_start,
                name_len,
                kind: new.kind,
                flags: new.flags,
                ..Node::default()
            });
        }
        let count = nodes.len() as u32;
        let p = self.node_mut(parent);
        p.first_child = first;
        p.child_count = count;
        let bytes: u64 = nodes.iter().map(|n| n.size).sum();
        let mut ancestor = parent;
        while ancestor != NO_PARENT {
            let a = self.node_mut(ancestor);
            a.size += bytes;
            a.items += count;
            ancestor = a.parent;
        }
        first
    }

    /// Mark node `i` as deleted and subtract it from all its ancestors.
    /// Does nothing if it or a folder above it is already deleted (its size
    /// was subtracted then), or if it is the root.
    pub fn remove(&mut self, i: u32) {
        let n = *self.node(i);
        if n.parent == NO_PARENT || self.gone(i) {
            return;
        }
        self.node_mut(i).flags |= flag::DELETED;
        let mut ancestor = n.parent;
        while ancestor != NO_PARENT {
            let a = self.node_mut(ancestor);
            a.size -= n.size;
            a.items -= n.items + 1;
            ancestor = a.parent;
        }
    }

    /// Node `i` or a folder above it was deleted (or moved away, or replaced
    /// by [`Tree::replace_children`]).
    pub fn gone(&self, i: u32) -> bool {
        let mut n = i;
        while n != NO_PARENT {
            let node = self.node(n);
            if node.flags & flag::DELETED != 0 {
                return true;
            }
            n = node.parent;
        }
        false
    }

    /// Replace what is below folder `dir` with what is below the root of
    /// `new`, a later scan of the same folder. The old entries stay in the
    /// arena, marked deleted, until the next full scan; the sizes and counts
    /// of `dir` and of every folder above it follow the new scan. (The one
    /// case where [`Tree::push_children`] is called a second time for a
    /// folder: its old children are removed first.)
    pub fn replace_children(&mut self, dir: u32, new: &Tree) {
        for c in self.children(dir) {
            self.remove(c);
        }
        let mut todo = vec![(ROOT, dir)];
        while let Some((from, to)) = todo.pop() {
            let kids = new.children(from);
            let nodes: Vec<NewNode> = kids
                .clone()
                .map(|c| {
                    let n = new.node(c);
                    // A folder is added with its own size: what is below it
                    // adds up when its children are added.
                    let below: u64 = new.children(c).map(|g| new.node(g).size).sum();
                    NewNode {
                        size: n.size - below,
                        mtime: n.mtime,
                        kind: n.kind,
                        flags: n.flags & !flag::DELETED,
                    }
                })
                .collect();
            let first = self.push_children(to, &nodes, kids.clone().map(|c| new.name(c)));
            for (k, c) in kids.enumerate() {
                if !new.children(c).is_empty() {
                    todo.push((c, first + k as u32));
                }
            }
        }
    }

    /// Full path of node `i`: the root name followed by the names below it.
    pub fn path(&self, i: u32) -> Vec<u8> {
        let mut parts = Vec::new();
        let mut n = i;
        while n != NO_PARENT {
            parts.push(n);
            n = self.node(n).parent;
        }
        let mut path = Vec::new();
        for (k, &n) in parts.iter().rev().enumerate() {
            if k > 0 && path.last() != Some(&b'/') {
                path.push(b'/');
            }
            path.extend_from_slice(self.name(n));
        }
        path
    }

    /// Bytes allocated for nodes and names (for memory diagnostics).
    pub fn heap_bytes(&self) -> usize {
        self.nodes.len() * NODE_CHUNK * size_of::<Node>()
            + self.names.iter().map(Vec::capacity).sum::<usize>()
    }

    fn push_node(&mut self, node: Node) {
        let off = self.len as usize & (NODE_CHUNK - 1);
        if off == 0 {
            self.nodes
                .push(vec![Node::default(); NODE_CHUNK].into_boxed_slice());
        }
        self.nodes.last_mut().expect("chunk exists")[off] = node;
        self.len = self
            .len
            .checked_add(1)
            .expect("more than 4 billion entries");
    }

    fn push_name(&mut self, name: &[u8]) -> (u32, u16) {
        // Linux names are at most 255 bytes and paths at most 4096.
        let len = name.len().min(u16::MAX as usize);
        let name = &name[..len];
        match self.names.last() {
            Some(chunk) if chunk.capacity() - chunk.len() >= len => {}
            _ => self.names.push(Vec::with_capacity(NAME_CHUNK.max(len))),
        }
        let chunk_index = self.names.len() - 1;
        let chunk = self.names.last_mut().expect("chunk exists");
        let start = (chunk_index << NAME_CHUNK_BITS) | chunk.len();
        chunk.extend_from_slice(name);
        (
            u32::try_from(start).expect("names exceed 4 GiB"),
            len as u16,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(size: u64) -> NewNode {
        NewNode {
            size,
            mtime: 0,
            kind: Kind::File,
            flags: 0,
        }
    }

    fn dir(size: u64) -> NewNode {
        NewNode {
            size,
            mtime: 0,
            kind: Kind::Dir,
            flags: 0,
        }
    }

    #[test]
    fn node_is_compact() {
        assert_eq!(size_of::<Node>(), 36);
    }

    #[test]
    fn sizes_roll_up_while_building() {
        let mut t = Tree::new(b"/root", 4, 0);
        let first = t.push_children(
            ROOT,
            &[file(10), dir(4), file(1)],
            [&b"a"[..], b"sub", b"c"],
        );
        assert_eq!(first, 1);
        let sub = first + 1;
        assert_eq!({ t.node(ROOT).size }, 4 + 10 + 4 + 1);
        assert_eq!({ t.node(ROOT).items }, 3);
        t.push_children(sub, &[file(100), file(200)], [&b"x"[..], b"y"]);

        assert_eq!(t.len(), 6);
        assert_eq!(t.name(ROOT), b"/root");
        assert_eq!({ t.node(ROOT).size }, 4 + 10 + 4 + 1 + 100 + 200);
        assert_eq!({ t.node(ROOT).items }, 5);
        assert_eq!({ t.node(sub).size }, 304);
        assert_eq!({ t.node(sub).items }, 2);
        assert_eq!(t.children(sub), 4..6);
        assert_eq!(t.name(5), b"y");
        assert_eq!({ t.node(5).parent }, sub);
        assert_eq!(t.path(5), b"/root/sub/y");
        assert_eq!(t.path(ROOT), b"/root");

        t.remove(sub);
        t.remove(sub); // twice is harmless
        t.remove(ROOT); // the root cannot be removed
        assert_eq!({ t.node(ROOT).size }, 4 + 10 + 1);
        assert_eq!({ t.node(ROOT).items }, 2);
        assert_ne!({ t.node(sub).flags } & flag::DELETED, 0);
    }

    #[test]
    fn many_nodes_and_names_span_chunks() {
        let mut t = Tree::new(b"/", 0, 0);
        let n = NODE_CHUNK * 3 + 7;
        let names: Vec<Vec<u8>> = (0..n).map(|i| format!("{i:0>200}").into_bytes()).collect();
        let nodes = vec![file(1); n];
        t.push_children(ROOT, &nodes, names.iter().map(Vec::as_slice));
        assert_eq!({ t.node(ROOT).size }, n as u64);
        assert_eq!({ t.node(ROOT).items }, n as u32);
        assert_eq!(t.path(1), [b"/", names[0].as_slice()].concat());
        for i in [0, NODE_CHUNK - 1, NODE_CHUNK, n - 1] {
            assert_eq!(t.name(i as u32 + 1), names[i].as_slice());
        }
    }

    #[test]
    fn a_folder_scanned_again_replaces_its_contents_and_the_sizes_above() {
        let leaf = |size, kind| NewNode {
            size,
            mtime: 0,
            kind,
            flags: 0,
        };
        // root(1)/a(2)/[x 10, sub(3)/[y 20]], root/b 5
        let mut t = Tree::new(b"/r", 1, 0);
        let first = t.push_children(
            ROOT,
            &[leaf(2, Kind::Dir), leaf(5, Kind::File)],
            [&b"a"[..], b"b"],
        );
        let a = first;
        let ax = t.push_children(
            a,
            &[leaf(10, Kind::File), leaf(3, Kind::Dir)],
            [&b"x"[..], b"sub"],
        );
        let y = t.push_children(ax + 1, &[leaf(20, Kind::File)], [&b"y"[..]]);
        assert_eq!((t.node(ROOT).size, t.node(ROOT).items), (41, 5));
        // The new scan of a: x grew to 15, sub is gone, z/w is new.
        let mut new = Tree::new(b"/r/a", 2, 0);
        let nf = new.push_children(
            ROOT,
            &[leaf(15, Kind::File), leaf(4, Kind::Dir)],
            [&b"x"[..], b"z"],
        );
        new.push_children(nf + 1, &[leaf(7, Kind::File)], [&b"w"[..]]);
        t.replace_children(a, &new);
        // a: own 2 + x 15 + z 4 + w 7 = 28; root: 1 + 28 + b 5.
        assert_eq!((t.node(a).size, t.node(a).items), (28, 3));
        assert_eq!((t.node(ROOT).size, t.node(ROOT).items), (34, 5));
        let names: Vec<&[u8]> = t.children(a).map(|c| t.name(c)).collect();
        assert_eq!(names, [&b"x"[..], b"z"]);
        let z = t.children(a).nth(1).unwrap();
        assert_eq!(t.path(t.children(z).next().unwrap()), b"/r/a/z/w");
        // The old entries are gone; removing one again changes nothing.
        assert!(t.gone(ax) && t.gone(y) && !t.gone(z));
        t.remove(y);
        assert_eq!({ t.node(ROOT).size }, 34);
        // A folder that is empty now.
        t.replace_children(a, &Tree::new(b"/r/a", 2, 0));
        assert_eq!(
            (t.node(a).size, t.node(a).items, t.children(a).len()),
            (2, 0, 0)
        );
        assert_eq!({ t.node(ROOT).size }, 8);
    }
}
