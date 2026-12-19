//! Directory browser: the current directory, its sorted and filtered view,
//! and the cursor. Pure state, no drawing; reads the tree that a background
//! scan may still be filling.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::storage::scan::{self, Options, Progress, Root};
use crate::storage::tree::{Kind, NO_PARENT, ROOT, Tree, flag};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    #[default]
    Size,
    Name,
    Date,
    Items,
}

impl SortKey {
    pub fn next(self) -> Self {
        match self {
            SortKey::Size => SortKey::Name,
            SortKey::Name => SortKey::Date,
            SortKey::Date => SortKey::Items,
            SortKey::Items => SortKey::Size,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Size => "size",
            SortKey::Name => "name",
            SortKey::Date => "date",
            SortKey::Items => "items",
        }
    }
}

/// A scan running in the background (or finished) and its tree.
pub struct ScanJob {
    pub tree: Arc<Mutex<Tree>>,
    pub progress: Arc<Progress>,
    /// How it scans (also for scanning a folder of it again).
    pub opts: Options,
    handle: Option<JoinHandle<()>>,
    started: Instant,
    elapsed: Option<Duration>,
}

impl ScanJob {
    pub fn start(root: Root, opts: Options) -> Self {
        let tree = Arc::new(Mutex::new(root.new_tree()));
        let progress = Arc::new(Progress::default());
        let handle = {
            let (tree, progress) = (Arc::clone(&tree), Arc::clone(&progress));
            thread::spawn(move || scan::scan_into(root, &opts, &progress, &tree))
        };
        ScanJob {
            tree,
            progress,
            opts,
            handle: Some(handle),
            started: Instant::now(),
            elapsed: None,
        }
    }

    /// A job for a tree that is already complete (tests).
    #[cfg(test)]
    pub fn finished(tree: Tree) -> Self {
        ScanJob {
            tree: Arc::new(Mutex::new(tree)),
            progress: Arc::default(),
            opts: Options::default(),
            handle: None,
            started: Instant::now(),
            elapsed: Some(Duration::ZERO),
        }
    }

    pub fn running(&self) -> bool {
        self.elapsed.is_none()
    }

    /// Scan time so far, or the total once finished.
    pub fn elapsed(&self) -> Duration {
        self.elapsed.unwrap_or_else(|| self.started.elapsed())
    }

    /// Returns true when the scan has just finished.
    pub fn poll_finished(&mut self) -> bool {
        if self.handle.as_ref().is_some_and(JoinHandle::is_finished) {
            // A panic in the scan thread aborts the process (panic=abort),
            // so join cannot fail in release builds.
            let _ = self.handle.take().map(JoinHandle::join);
            self.elapsed = Some(self.started.elapsed());
            return true;
        }
        false
    }

    pub fn lock(&self) -> MutexGuard<'_, Tree> {
        self.tree.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for ScanJob {
    fn drop(&mut self) {
        // Stop a scan we no longer show; its thread exits on its own.
        self.progress.cancel.store(true, Relaxed);
    }
}

pub struct Browser {
    pub job: ScanJob,
    /// A folder (node) being scanned again (`r` / F5).
    pub rescan: Option<(u32, ScanJob)>,
    /// The end of the scan was handled for the history (kept or not).
    pub history_done: bool,
    /// When this scan was kept in the history (it is left out of `n`).
    pub recorded_at: Option<u64>,
    /// Directory being shown.
    pub dir: u32,
    /// Children of `dir` after filter and sort, as node indices.
    pub view: Vec<u32>,
    /// Cursor position in `view`.
    pub selected: usize,
    /// First visible row (kept up to date by the renderer).
    pub offset: usize,
    /// Number of visible rows at the last render.
    pub page: usize,
    pub sort: SortKey,
    pub reverse: bool,
    pub show_hidden: bool,
    /// Case-insensitive name filter for the current directory.
    pub filter: String,
    /// The `/` search line is being edited.
    pub searching: bool,
    /// Marked nodes (Space, `a`, `i`); may span directories.
    pub marks: HashSet<u32>,
    /// One-line result of the last action, shown in the status bar.
    pub message: Option<String>,
    /// (size, items) of `dir` when `view` was built; detects live changes.
    stamp: (u64, u32),
    shown_items: u64,
    last_tick: Instant,
}

impl Browser {
    pub fn new(job: ScanJob) -> Self {
        let mut b = Browser {
            job,
            rescan: None,
            history_done: false,
            recorded_at: None,
            dir: ROOT,
            view: Vec::new(),
            selected: 0,
            offset: 0,
            page: 1,
            sort: SortKey::default(),
            reverse: false,
            show_hidden: true,
            filter: String::new(),
            searching: false,
            marks: HashSet::new(),
            message: None,
            stamp: (0, 0),
            shown_items: 0,
            last_tick: Instant::now(),
        };
        b.refresh();
        b
    }

    /// A scan runs (the first one, or a folder scanned again): actions
    /// that change or read the whole tree wait.
    pub fn busy(&self) -> bool {
        self.job.running() || self.rescan.is_some()
    }

    /// `r` / F5: scan the folder shown again, in the background; the list
    /// stays as it is until that scan is done (see [`Browser::finish_rescan`]).
    /// At the top it is a new scan, shown as it runs like the first one (the
    /// old tree goes at once: never two whole trees in memory).
    pub fn start_rescan(&mut self) -> Result<(), String> {
        if self.busy() {
            return Err("Wait until the scan is done.".to_owned());
        }
        let path = {
            use std::os::unix::ffi::OsStrExt;
            std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&self.job.lock().path(self.dir)))
        };
        let root = scan::open_root(&path, &self.job.opts)
            .map_err(|e| format!("Cannot scan {} again: {e}", path.display()))?;
        let job = ScanJob::start(root, self.job.opts);
        if self.dir == ROOT {
            self.job = job;
            self.history_done = false;
            self.recorded_at = None;
            self.marks.clear();
            self.selected = 0;
            self.offset = 0;
            self.refresh();
        } else {
            self.rescan = Some((self.dir, job));
        }
        Ok(())
    }

    /// Esc while a folder is scanned again: stop it, change nothing.
    pub fn stop_rescan(&mut self) {
        // Dropping the job cancels its scan.
        if self.rescan.take().is_some() {
            self.message = Some("Stopped: the folder was not scanned again.".to_owned());
        }
    }

    /// The folder scanned again is done: put its new contents in the tree
    /// and say what changed. Returns false when nothing was waiting.
    pub fn finish_rescan(&mut self) -> bool {
        if !self.rescan.as_mut().is_some_and(|(_, j)| {
            j.poll_finished();
            !j.running()
        }) {
            return false;
        }
        let Some((dir, job)) = self.rescan.take() else {
            return false;
        };
        let keep = self
            .selected_node()
            .map(|n| self.job.lock().name(n).to_vec());
        let errors = job.progress.errors.load(Relaxed);
        let (name, before, after) = {
            let mut t = self.job.lock();
            if t.gone(dir) {
                drop(t);
                self.message = Some("Not updated: the folder was deleted meanwhile.".to_owned());
                return true;
            }
            let before = t.node(dir).size;
            t.replace_children(dir, &job.lock());
            self.marks.retain(|&m| !t.gone(m));
            (t.path(dir), before, t.node(dir).size)
        };
        self.refresh();
        if let Some(keep) = keep {
            let t = self.job.lock();
            if let Some(i) = self.view.iter().position(|&v| t.name(v) == keep) {
                self.selected = i;
            }
        }
        let mut msg = format!(
            "Scanned again: {} · {} -> {}",
            crate::ui::display_name(&name),
            crate::ui::format_size(before),
            crate::ui::format_size(after)
        );
        if errors > 0 {
            msg.push_str(&format!(" · {} without access", crate::ui::group(errors)));
        }
        self.message = Some(msg);
        true
    }

    /// Node under the cursor.
    pub fn selected_node(&self) -> Option<u32> {
        self.view.get(self.selected).copied()
    }

    /// Rebuild the view, keeping the cursor on the same entry if possible.
    pub fn refresh(&mut self) {
        let keep = self.selected_node();
        let job_tree = Arc::clone(&self.job.tree);
        let tree = job_tree.lock().unwrap_or_else(PoisonError::into_inner);
        self.view = build_view(&tree, self.dir, self);
        let d = tree.node(self.dir);
        self.stamp = (d.size, d.items);
        drop(tree);
        self.selected = keep
            .and_then(|n| self.view.iter().position(|&v| v == n))
            .unwrap_or_else(|| self.selected.min(self.view.len().saturating_sub(1)));
    }

    /// Call on every timer tick and after events. Returns true if the screen
    /// needs a redraw (scan progress or the shown directory changed).
    pub fn tick(&mut self) -> bool {
        if !self.job.running() {
            return false;
        }
        let finished = self.job.poll_finished();
        // Fast key repeat calls this often: look at the scan at most once
        // per refresh interval (re-sorting a big directory is not free),
        // except while the list is still empty: the first rows show at once.
        if !finished
            && !(self.view.is_empty() && self.filter.is_empty())
            && self.last_tick.elapsed() < crate::SCAN_REFRESH
        {
            return false;
        }
        self.last_tick = Instant::now();
        let items = self.job.progress.items.load(Relaxed);
        let mut changed = finished || items != self.shown_items;
        self.shown_items = items;
        let d = *self.job.lock().node(self.dir);
        if finished || (d.size, d.items) != self.stamp {
            self.refresh();
            changed = true;
        }
        changed
    }

    pub fn move_by(&mut self, delta: isize) {
        let last = self.view.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
    }

    pub fn page_down(&mut self) {
        self.move_by(self.page.max(1) as isize);
    }

    pub fn page_up(&mut self) {
        self.move_by(-(self.page.max(1) as isize));
    }

    pub fn top(&mut self) {
        self.selected = 0;
    }

    pub fn bottom(&mut self) {
        self.selected = self.view.len().saturating_sub(1);
    }

    /// Open the selected directory. Returns false if it is not one.
    pub fn enter(&mut self) -> bool {
        let Some(node) = self.selected_node() else {
            return false;
        };
        let n = *self.job.lock().node(node);
        if n.kind != Kind::Dir || n.flags & flag::OTHER_FS != 0 {
            return false;
        }
        self.dir = node;
        self.selected = 0;
        self.offset = 0;
        self.clear_filter_quietly();
        self.refresh();
        self.selected = 0;
        true
    }

    /// Show the directory that contains `node`, with the cursor on it
    /// (hidden entries are switched on if needed).
    pub fn jump_to(&mut self, node: u32) {
        let (parent, hidden) = {
            let t = self.job.lock();
            (t.node(node).parent, t.name(node).starts_with(b"."))
        };
        self.clear_filter_quietly();
        if parent == NO_PARENT {
            self.dir = node;
            self.refresh();
            self.selected = 0;
            return;
        }
        self.dir = parent;
        self.show_hidden |= hidden;
        self.refresh();
        self.selected = self.view.iter().position(|&v| v == node).unwrap_or(0);
    }

    /// Go to the parent directory, with the cursor on the one we left.
    /// Returns false at the scan root.
    pub fn leave(&mut self) -> bool {
        let parent = self.job.lock().node(self.dir).parent;
        if parent == NO_PARENT {
            return false;
        }
        let from = self.dir;
        self.dir = parent;
        self.clear_filter_quietly();
        self.refresh();
        self.selected = self.view.iter().position(|&v| v == from).unwrap_or(0);
        true
    }

    pub fn cycle_sort(&mut self) {
        self.sort = self.sort.next();
        self.reverse = false;
        self.refresh();
    }

    pub fn toggle_reverse(&mut self) {
        self.reverse = !self.reverse;
        self.refresh();
    }

    pub fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.refresh();
    }

    pub fn start_search(&mut self) {
        self.searching = true;
    }

    pub fn search_push(&mut self, c: char) {
        self.filter.push(c);
        self.refresh();
        self.selected = 0;
    }

    pub fn search_pop(&mut self) {
        self.filter.pop();
        self.refresh();
    }

    /// Close the search line and remove the filter.
    pub fn clear_filter(&mut self) {
        self.clear_filter_quietly();
        self.refresh();
    }

    fn clear_filter_quietly(&mut self) {
        self.searching = false;
        self.filter.clear();
    }

    /// Space: toggle the mark on the selected entry and move down.
    pub fn toggle_mark(&mut self) {
        if let Some(n) = self.selected_node() {
            if !self.marks.remove(&n) {
                self.marks.insert(n);
            }
            self.move_by(1);
        }
    }

    /// `a`: mark every entry in the current view.
    pub fn mark_all(&mut self) {
        self.marks.extend(self.view.iter().copied());
    }

    /// `i`: invert the marks in the current view.
    pub fn invert_marks(&mut self) {
        for n in &self.view {
            if !self.marks.remove(n) {
                self.marks.insert(*n);
            }
        }
    }

    /// Number and total size of the marked entries (nested marks counted once).
    pub fn marked_total(&self) -> (usize, u64) {
        let nodes = self.action_nodes_from(&self.marks);
        let tree = self.job.lock();
        (nodes.len(), nodes.iter().map(|&n| tree.node(n).size).sum())
    }

    /// What `d`/`D` act on: the marked entries, or else the selected one.
    /// A marked entry inside another marked directory is left out (it goes
    /// with its parent).
    pub fn action_nodes(&self) -> Vec<u32> {
        if self.marks.is_empty() {
            self.selected_node().into_iter().collect()
        } else {
            self.action_nodes_from(&self.marks)
        }
    }

    fn action_nodes_from(&self, set: &HashSet<u32>) -> Vec<u32> {
        let tree = self.job.lock();
        let mut nodes: Vec<u32> = set
            .iter()
            .copied()
            .filter(|&n| {
                let mut p = tree.node(n).parent;
                while p != NO_PARENT {
                    if set.contains(&p) {
                        return false;
                    }
                    p = tree.node(p).parent;
                }
                tree.node(n).flags & flag::DELETED == 0
            })
            .collect();
        nodes.sort_unstable();
        nodes
    }

    /// Take deleted entries out of the tree, the marks and the view.
    pub fn remove_nodes(&mut self, nodes: &[u32]) {
        let tree_arc = Arc::clone(&self.job.tree);
        let mut tree = tree_arc.lock().unwrap_or_else(PoisonError::into_inner);
        for &n in nodes {
            tree.remove(n);
        }
        // Marks on removed entries, or inside removed directories, go too.
        self.marks.retain(|&m| {
            let mut p = m;
            while p != NO_PARENT {
                if tree.node(p).flags & flag::DELETED != 0 {
                    return false;
                }
                p = tree.node(p).parent;
            }
            true
        });
        drop(tree);
        self.refresh();
    }

    /// Keep the cursor visible in a list of `rows` lines.
    pub fn scroll_to_cursor(&mut self, rows: usize) {
        self.page = rows;
        if rows == 0 {
            return;
        }
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + rows {
            self.offset = self.selected + 1 - rows;
        }
        self.offset = self.offset.min(self.view.len().saturating_sub(rows));
    }
}

fn build_view(tree: &Tree, dir: u32, b: &Browser) -> Vec<u32> {
    let needle = b.filter.to_lowercase();
    let visible = |i: &u32| {
        let name = tree.name(*i);
        tree.node(*i).flags & flag::DELETED == 0
            && (b.show_hidden || !name.starts_with(b"."))
            && (needle.is_empty()
                || String::from_utf8_lossy(name)
                    .to_lowercase()
                    .contains(&needle))
    };
    let mut view: Vec<u32> = tree.children(dir).filter(visible).collect();
    match b.sort {
        // Keys are copied out first: sorting plain keys is much faster than
        // chasing node indices in the comparator (100k+ entries).
        SortKey::Size => sort_by_key(&mut view, |i| Reverse(tree.node(i).size)),
        SortKey::Date => sort_by_key(&mut view, |i| Reverse(tree.node(i).mtime)),
        SortKey::Items => {
            sort_by_key(&mut view, |i| {
                let n = tree.node(i);
                (Reverse(n.items), Reverse(n.size))
            });
        }
        SortKey::Name => {
            view.sort_by_cached_key(|&i| String::from_utf8_lossy(tree.name(i)).to_lowercase());
        }
    }
    if b.reverse {
        view.reverse();
    }
    view
}

/// Stable sort of `view` by a copied key (ties keep scan order).
fn sort_by_key<K: Ord + Copy>(view: &mut Vec<u32>, key: impl Fn(u32) -> K) {
    let mut keyed: Vec<(K, u32)> = view.iter().map(|&i| (key(i), i)).collect();
    keyed.sort_unstable();
    view.clear();
    view.extend(keyed.into_iter().map(|(_, i)| i));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::tree::NewNode;

    fn node(size: u64, mtime: u32, kind: Kind) -> NewNode {
        NewNode {
            size,
            mtime,
            kind,
            flags: 0,
        }
    }

    /// /r: big.iso 500, .hidden 50, docs/ (a.txt 10, b.txt 20), Zeta 5, other/ (other fs)
    fn browser() -> Browser {
        let mut t = Tree::new(b"/r", 0, 0);
        let mut other = node(0, 7, Kind::Dir);
        other.flags = flag::OTHER_FS;
        let first = t.push_children(
            ROOT,
            &[
                node(500, 3, Kind::File),
                node(50, 9, Kind::File),
                node(4, 1, Kind::Dir),
                node(5, 2, Kind::File),
                other,
            ],
            [&b"big.iso"[..], b".hidden", b"docs", b"Zeta", b"other"],
        );
        t.push_children(
            first + 2,
            &[node(10, 1, Kind::File), node(20, 1, Kind::File)],
            [&b"a.txt"[..], b"b.txt"],
        );
        Browser::new(ScanJob::finished(t))
    }

    fn names(b: &Browser) -> Vec<String> {
        let t = b.job.lock();
        b.view
            .iter()
            .map(|&i| String::from_utf8_lossy(t.name(i)).into_owned())
            .collect()
    }

    #[test]
    fn default_sort_is_size_descending() {
        let b = browser();
        assert_eq!(names(&b), ["big.iso", ".hidden", "docs", "Zeta", "other"]);
    }

    #[test]
    fn sort_keys_and_reverse() {
        let mut b = browser();
        b.cycle_sort();
        assert_eq!(b.sort, SortKey::Name);
        assert_eq!(names(&b), [".hidden", "big.iso", "docs", "other", "Zeta"]);
        b.toggle_reverse();
        assert_eq!(names(&b), ["Zeta", "other", "docs", "big.iso", ".hidden"]);
        b.cycle_sort();
        assert_eq!(b.sort, SortKey::Date);
        assert!(!b.reverse);
        assert_eq!(names(&b), [".hidden", "other", "big.iso", "Zeta", "docs"]);
        b.cycle_sort();
        assert_eq!(b.sort, SortKey::Items);
        assert_eq!(names(&b)[0], "docs");
    }

    #[test]
    fn hidden_toggle_and_filter() {
        let mut b = browser();
        b.toggle_hidden();
        assert_eq!(names(&b), ["big.iso", "docs", "Zeta", "other"]);
        b.toggle_hidden();
        b.start_search();
        for c in "ZE".chars() {
            b.search_push(c);
        }
        assert_eq!(names(&b), ["Zeta"]);
        b.search_pop();
        assert_eq!(names(&b), ["Zeta"]); // "z"
        b.clear_filter();
        assert!(!b.searching);
        assert_eq!(b.view.len(), 5);
    }

    #[test]
    fn enter_and_leave_keep_cursor() {
        let mut b = browser();
        b.move_by(2);
        assert!(b.enter(), "docs is a directory");
        assert_eq!(names(&b), ["b.txt", "a.txt"]);
        assert!(!b.enter(), "a file cannot be opened");
        assert!(b.leave());
        assert_eq!(b.selected, 2, "cursor back on docs");
        assert!(!b.leave(), "already at the root");
    }

    #[test]
    fn other_fs_dirs_are_not_entered() {
        let mut b = browser();
        b.bottom();
        assert_eq!(names(&b)[b.selected], "other");
        assert!(!b.enter());
    }

    #[test]
    fn cursor_movement_is_clamped() {
        let mut b = browser();
        b.move_by(-3);
        assert_eq!(b.selected, 0);
        b.move_by(100);
        assert_eq!(b.selected, 4);
        b.scroll_to_cursor(2);
        assert_eq!(b.offset, 3);
        b.page_up();
        assert_eq!(b.selected, 2);
        b.top();
        b.scroll_to_cursor(2);
        assert_eq!(b.offset, 0);
    }

    #[test]
    fn marks_and_action_targets() {
        let mut b = browser();
        assert_eq!(b.action_nodes().len(), 1, "no marks: the selected entry");
        b.toggle_mark(); // big.iso
        assert_eq!(b.selected, 1, "space moves down");
        b.move_by(1);
        let docs = b.selected_node().unwrap();
        assert!(b.enter());
        b.mark_all(); // a.txt, b.txt inside docs
        assert!(b.leave());
        b.toggle_mark(); // docs itself
        assert_eq!(
            b.marked_total(),
            (2, 500 + 34),
            "docs counts once with its contents"
        );
        assert_eq!(b.action_nodes().len(), 2);
        b.remove_nodes(&[docs]);
        assert_eq!(b.marks.len(), 1, "docs and the marks inside it are gone");
        assert!(!names(&b).contains(&"docs".to_owned()));
        assert_eq!({ b.job.lock().node(ROOT).size }, 500 + 50 + 5);
        b.invert_marks();
        assert_eq!(b.marks.len(), 3, "all but big.iso in the view");
    }

    #[test]
    fn filter_resets_when_changing_directory() {
        let mut b = browser();
        b.start_search();
        for c in "doc".chars() {
            b.search_push(c);
        }
        assert!(b.enter());
        assert!(b.filter.is_empty() && !b.searching);
    }
}
