//! Find view (`f`): names below a folder, found while typing, from the
//! name index ([`crate::files::index`]). Read-only: it only shows, opens
//! (never runs) and goes to the folder of a hit.
//!
//! The index is built once on a background thread and kept by
//! [`crate::files::Files`]; it is built again when it is older than
//! [`crate::files::index::MAX_AGE`] or this program changed files since, the old one staying in
//! use meanwhile (when it is small). What is at a shown row's path now is
//! looked at again (`statx`, no follow) off this thread: a row whose file is
//! gone says so.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::files::dir::Kind;
use crate::files::index::{Build, Finder, Index, KEEP_OLD};
use crate::files::search::Query;
use crate::files::views::look::{Here, Looker};

pub struct Row {
    pub path: PathBuf,
    /// The kind when indexed.
    pub kind: Kind,
    /// What is there now.
    pub here: Here,
}

pub struct FindView {
    /// The folder searched.
    pub base: PathBuf,
    /// What is typed.
    pub text: String,
    /// Keys go to the text (else to the list).
    pub typing: bool,
    /// The best hits, best first.
    pub rows: Vec<Row>,
    /// Hits in all.
    pub total: usize,
    /// There may be more hits than `total`: the search stopped at the
    /// names with the letters in order it shows.
    pub more: bool,
    /// How long the search of the rows shown took.
    pub took: Duration,
    /// Why there is no index.
    pub error: Option<String>,
    /// The index searched.
    pub index: Option<Arc<Index>>,
    /// Cursor row.
    pub selected: usize,
    /// First shown row (kept by the drawing code).
    pub offset: usize,
    /// Rows per page (set by the drawing code).
    pub page: usize,
    hidden: bool,
    finder: Option<Finder>,
    build: Option<Build>,
    /// A newly built index, for [`crate::files::Files`] to keep.
    built: Option<Arc<Index>>,
    /// The last query asked, and the one the rows answer.
    asked: u64,
    answered: u64,
    looker: Looker,
    /// The last time [`Self::poll`] asked for a redraw while indexing.
    shown: Instant,
}

/// While indexing, the count of names is redrawn this often.
const REDRAW: Duration = Duration::from_millis(100);

impl FindView {
    /// Find below `base`, with the index in `cache` when it holds `base`
    /// and is not stale; else one is built (`cache` is emptied when the
    /// old index is too big to keep meanwhile).
    pub fn open(base: PathBuf, hidden: bool, cache: &mut Option<Arc<Index>>) -> FindView {
        let mut v = FindView {
            base,
            text: String::new(),
            typing: true,
            rows: Vec::new(),
            total: 0,
            more: false,
            took: Duration::ZERO,
            error: None,
            index: None,
            selected: 0,
            offset: 0,
            page: 10,
            hidden,
            finder: None,
            build: None,
            built: None,
            asked: 0,
            answered: 0,
            looker: Looker::default(),
            shown: Instant::now(),
        };
        let usable = cache.as_ref().and_then(|ix| {
            let within = ix.lookup(&v.base).filter(|_| ix.hidden == hidden)?;
            Some((Arc::clone(ix), within))
        });
        match usable {
            Some((ix, within)) => {
                let stale = ix.stale();
                if !stale || ix.bytes() <= KEEP_OLD {
                    v.use_index(ix, within);
                }
                if stale {
                    if v.index.is_none() {
                        *cache = None;
                    }
                    v.rebuild();
                }
            }
            None => {
                // Never two big indexes at once.
                if cache.as_ref().is_some_and(|ix| ix.bytes() > KEEP_OLD) {
                    *cache = None;
                }
                v.rebuild();
            }
        }
        v
    }

    fn use_index(&mut self, ix: Arc<Index>, within: Option<u32>) {
        match Finder::start(Arc::clone(&ix), within) {
            Ok(f) => {
                self.finder = Some(f);
                self.index = Some(ix);
                self.ask();
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// Build the index of the folder again (the one in use stays until
    /// then).
    pub fn rebuild(&mut self) {
        match Build::start(self.base.clone(), self.hidden) {
            Ok(b) => self.build = Some(b),
            Err(e) => self.error = Some(e),
        }
    }

    /// Indexing, with no index to search yet.
    pub fn indexing(&self) -> Option<usize> {
        self.build
            .as_ref()
            .filter(|_| self.finder.is_none())
            .map(Build::names)
    }

    /// The index is being built again (the old one is searched meanwhile).
    pub fn updating(&self) -> bool {
        self.build.is_some() && self.finder.is_some()
    }

    /// Waiting for an answer of the search.
    pub fn searching(&self) -> bool {
        self.finder.is_some() && self.answered < self.asked
    }

    /// The text changed: search again (or show nothing for no text).
    pub fn ask(&mut self) {
        self.asked += 1;
        let Some(q) = Query::parse(&self.text) else {
            self.answered = self.asked;
            self.set_rows(Vec::new(), 0, Duration::ZERO);
            self.more = false;
            return;
        };
        if let Some(f) = &self.finder {
            f.ask(self.asked, q);
        }
    }

    fn set_rows(&mut self, rows: Vec<(PathBuf, Kind)>, total: usize, took: Duration) {
        self.rows = rows
            .into_iter()
            .map(|(path, kind)| Row {
                path,
                kind,
                here: Here::Unread,
            })
            .collect();
        self.total = total;
        self.took = took;
        self.selected = 0;
        self.offset = 0;
        // Answers carry row numbers: a new list, new workers.
        self.looker = Looker::default();
    }

    /// Something runs that the screen waits for.
    pub fn running(&self) -> bool {
        self.build.is_some() || self.searching() || self.rows.iter().any(|r| r.here.waiting())
    }

    /// Take a built index, answers of the search and of the rows on
    /// screen. True when the screen changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(done) = self.build.as_mut().and_then(Build::take) {
            self.build = None;
            changed = true;
            match done {
                Ok(ix) => {
                    let ix = Arc::new(ix);
                    self.built = Some(Arc::clone(&ix));
                    self.finder = None;
                    self.answered = self.asked;
                    self.error = None;
                    self.use_index(ix, None);
                }
                Err(e) if self.finder.is_none() => self.error = Some(e),
                // The old index stays in use.
                Err(_) => {}
            }
        }
        if let Some(a) = self.finder.as_ref().and_then(Finder::answer)
            && a.id > self.answered
        {
            self.answered = a.id;
            self.set_rows(a.rows, a.total, a.took);
            self.more = a.more;
            changed = true;
        }
        for (i, here) in self.looker.answers(self.rows.iter().map(|r| r.here)) {
            if let Some(r) = self.rows.get_mut(i) {
                r.here = here;
                changed = true;
            }
        }
        if self.indexing().is_some() && self.shown.elapsed() >= REDRAW {
            self.shown = Instant::now();
            changed = true;
        }
        changed
    }

    /// A newly built index, once.
    pub fn take_built(&mut self) -> Option<Arc<Index>> {
        self.built.take()
    }

    /// Row `i` is on screen: have its path looked at, once (queued by
    /// [`Self::send`] after the frame).
    pub fn want(&mut self, i: usize) {
        if let Some(r) = self.rows.get_mut(i)
            && r.here == Here::Unread
        {
            r.here = Here::Asked(Instant::now());
            self.looker.ask(i, &r.path);
        }
    }

    /// Queue the rows asked for in this frame.
    pub fn send(&mut self) {
        for i in self.looker.send() {
            self.rows[i].here = Here::Unread;
        }
    }

    pub fn selected_row(&self) -> Option<&Row> {
        self.rows.get(self.selected)
    }

    pub fn move_by(&mut self, delta: isize) -> bool {
        let before = self.selected;
        let last = self.rows.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
        self.selected != before
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testdir::TestDir;

    /// Poll until nothing runs (rows on screen looked at, if wanted).
    pub(crate) fn settle(v: &mut FindView) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            v.poll();
            let shown = v.rows.len().min(20);
            for i in 0..shown {
                v.want(i);
            }
            v.send();
            if !v.running() {
                return;
            }
            assert!(Instant::now() < end, "find did not settle");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn rel(v: &FindView) -> Vec<String> {
        v.rows
            .iter()
            .map(|r| {
                r.path
                    .strip_prefix(&v.base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    fn typed(v: &mut FindView, text: &str) {
        v.text = text.to_owned();
        v.ask();
    }

    #[test]
    fn names_are_found_while_typing_and_gone_rows_say_so() {
        let t = TestDir::new();
        for name in ["b/note.md", "a/note.md", "c/x/note.md", "note.md", "other"] {
            t.write(name, b"x");
        }
        let mut cache = None;
        let mut v = FindView::open(t.path(""), false, &mut cache);
        assert!(v.indexing().is_some() || v.index.is_none());
        typed(&mut v, "NOTE");
        settle(&mut v);
        assert!(v.indexing().is_none() && v.error.is_none());
        // Exact case: nothing is called NOTE.
        assert_eq!(v.total, 0);
        typed(&mut v, "note");
        settle(&mut v);
        // The name itself, shallow first.
        assert_eq!(rel(&v)[0], "note.md");
        assert_eq!(v.total, 4);
        // Kept for the next `f`.
        let ix = v.take_built().unwrap();
        assert!(v.take_built().is_none());
        cache = Some(ix);
        // A hit that is gone by now.
        std::fs::remove_file(t.path("a/note.md")).unwrap();
        let mut v = FindView::open(t.path(""), false, &mut cache);
        assert!(v.indexing().is_none(), "the kept index is used");
        typed(&mut v, "note");
        settle(&mut v);
        let gone: Vec<_> = v
            .rows
            .iter()
            .filter(|r| r.here == Here::Gone)
            .map(|r| r.path.clone())
            .collect();
        assert_eq!(gone, [t.path("a/note.md")]);
        assert!(v.rows.iter().all(|r| r.here != Here::Unread));
        // No text: no rows.
        typed(&mut v, "");
        settle(&mut v);
        assert!(v.rows.is_empty() && v.total == 0);
        v.selected = 0;
        assert!(!v.move_by(1));
    }

    #[test]
    fn a_folder_inside_the_kept_index_is_searched_alone() {
        let t = TestDir::new();
        t.write("a/b/note.md", b"");
        t.write("c/note.md", b"");
        let mut cache = None;
        let mut v = FindView::open(t.path(""), false, &mut cache);
        settle(&mut v);
        cache = v.take_built();
        let mut v = FindView::open(t.path("a"), false, &mut cache);
        assert!(v.indexing().is_none());
        typed(&mut v, "note");
        settle(&mut v);
        assert_eq!(rel(&v), ["b/note.md"]);
        // Hidden files asked for: another index.
        let v = FindView::open(t.path("a"), true, &mut cache);
        assert!(v.build.is_some() && v.finder.is_none());
    }

    #[test]
    fn a_folder_that_cannot_be_read_says_why() {
        let t = TestDir::new();
        let mut cache = None;
        let mut v = FindView::open(t.path("none"), false, &mut cache);
        settle(&mut v);
        assert!(v.error.as_deref().unwrap().starts_with("Cannot open"));
        assert!(!v.running());
    }

    #[test]
    fn closing_while_indexing_stops_at_once() {
        let t = TestDir::new();
        for d in 0..50 {
            for f in 0..100 {
                t.write(&format!("d{d}/f{f}"), b"");
            }
        }
        let mut cache = None;
        let v = FindView::open(t.path(""), false, &mut cache);
        let started = Instant::now();
        drop(v);
        assert!(started.elapsed() < Duration::from_millis(100));
    }
}
