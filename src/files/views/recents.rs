//! Recents view: the files the desktop lists as recently used
//! (`recently-used.xbel`, see [`crate::core::recent`]). Read-only: it only
//! shows, opens (never runs) and goes to the folder.
//!
//! The list is read on a background thread ("Loading…" until then) and
//! shows at once, in the file's order (newest first). What is at a path
//! now (kind, size, gone) is looked at only for rows on screen, once each,
//! by the workers of [`super::look`], so a dead disk never freezes the
//! screen.

use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Instant;

use crate::core::recent::{self, Parsed, Recent};
use crate::files::views::look::{Here, Looker};

pub struct Row {
    pub path: PathBuf,
    /// Last use, seconds since 1970 (UTC).
    pub when: Option<i64>,
    pub here: Here,
}

type Loaded = Result<(Vec<Row>, usize), String>;

pub struct RecentsView {
    pub rows: Vec<Row>,
    /// Bookmarks left out (not a local file, hostile, over the limit).
    pub skipped: usize,
    /// Why the list could not be read.
    pub error: Option<String>,
    /// Cursor row.
    pub selected: usize,
    /// First shown row (kept by the drawing code).
    pub offset: usize,
    /// Rows per page (set by the drawing code).
    pub page: usize,
    job: Option<JoinHandle<Loaded>>,
    looker: Looker,
}

impl RecentsView {
    /// Start reading `file` (`None`: nothing to read) in the background.
    pub fn open(file: Option<PathBuf>) -> RecentsView {
        RecentsView::with_looker(file, Looker::default())
    }

    fn with_looker(file: Option<PathBuf>, looker: Looker) -> RecentsView {
        let job = file.map(|f| std::thread::spawn(move || load(&f)));
        let mut v = RecentsView {
            rows: Vec::new(),
            skipped: 0,
            error: None,
            selected: 0,
            offset: 0,
            page: 10,
            job,
            looker,
        };
        if v.job.is_none() {
            v.take(Ok((Vec::new(), 0)));
        }
        v
    }

    /// Still reading the list.
    pub fn loading(&self) -> bool {
        self.job.is_some()
    }

    /// A row on screen waits for its answer (for a short while).
    pub fn waiting(&self) -> bool {
        self.rows.iter().any(|r| r.here.waiting())
    }

    /// Take the list once read, and the answers about rows. Returns true
    /// when something changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        for (i, here) in self.looker.answers(self.rows.iter().map(|r| r.here)) {
            if let Some(r) = self.rows.get_mut(i) {
                r.here = here;
                changed = true;
            }
        }
        if self.job.as_ref().is_some_and(JoinHandle::is_finished) {
            let done = self.job.take().map(JoinHandle::join);
            let loaded = match done {
                Some(Ok(l)) => l,
                _ => Err("cannot read the recent files list".to_owned()),
            };
            self.take(loaded);
            changed = true;
        }
        changed
    }

    fn take(&mut self, loaded: Loaded) {
        match loaded {
            Ok((rows, skipped)) => (self.rows, self.skipped) = (rows, skipped),
            Err(e) => self.error = Some(e),
        }
        self.selected = 0;
        self.offset = 0;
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

/// Read and parse `file`. No path is looked at here.
fn load(file: &Path) -> Loaded {
    let Parsed { items, skipped } = recent::load(file)?.unwrap_or_default();
    let rows = items
        .into_iter()
        .map(|Recent { path, when }| Row {
            path,
            when,
            here: Here::Unread,
        })
        .collect();
    Ok((rows, skipped))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::files::dir::Kind;
    use crate::files::views::look::tests::hanging_look;
    use crate::files::views::look::{ANSWER_WAIT, WORKERS};
    use crate::testdir::TestDir;
    use std::time::Duration;

    /// Wait for the list, then look at every row (tests only).
    pub(crate) fn wait(v: &mut RecentsView) {
        let start = Instant::now();
        let ready = |v: &mut RecentsView| {
            assert!(start.elapsed().as_secs() < 10, "no answer");
            v.poll();
            std::thread::sleep(Duration::from_millis(1));
        };
        while v.loading() {
            ready(v);
        }
        (0..v.rows.len()).for_each(|i| v.want(i));
        v.send();
        while v.rows.iter().any(|r| matches!(r.here, Here::Asked(_))) {
            ready(v);
        }
    }

    fn list(t: &TestDir, rels: &[&str]) -> PathBuf {
        let marks: String = rels
            .iter()
            .enumerate()
            .map(|(i, rel)| {
                format!(
                    "<bookmark href=\"file://{}\" modified=\"2026-12-{:02}T10:00:00Z\"/>\n",
                    t.path(rel).display(),
                    28 - i
                )
            })
            .collect();
        t.write(
            "data/recently-used.xbel",
            format!("<xbel>{marks}<bookmark href=\"https://x\"/></xbel>").as_bytes(),
        );
        t.path("data/recently-used.xbel")
    }

    #[test]
    fn rows_say_what_is_there_now() {
        let t = TestDir::new();
        t.write("work/a.txt", b"12345");
        std::fs::create_dir(t.path("work/dir")).unwrap();
        std::os::unix::fs::symlink("/etc", t.path("work/link")).unwrap();
        let file = list(
            &t,
            &["work/a.txt", "work/dir", "work/link", "work/gone.txt"],
        );
        let mut v = RecentsView::open(Some(file));
        wait(&mut v);
        let here: Vec<_> = v.rows.iter().map(|r| r.here).collect();
        let dir_size = here[1].known().unwrap().1;
        assert_eq!(
            here,
            [
                Here::Is(Kind::File, 5),
                Here::Is(Kind::Dir, dir_size),
                Here::Is(Kind::Symlink, 4),
                Here::Gone
            ]
        );
        assert_eq!((v.skipped, v.error.as_deref()), (1, None));
        assert!(v.move_by(10) && v.selected == 3 && !v.move_by(1));
        // No file: an empty list, no error; a bad file: the reason.
        let mut none = RecentsView::open(Some(t.path("data/none.xbel")));
        wait(&mut none);
        assert!(none.rows.is_empty() && none.error.is_none());
        t.write("data/dtd.xbel", b"<!DOCTYPE x><xbel/>");
        let mut bad = RecentsView::open(Some(t.path("data/dtd.xbel")));
        wait(&mut bad);
        assert!(bad.error.as_deref().unwrap().contains("DTD"));
        assert!(!RecentsView::open(None).loading());
    }

    #[test]
    fn a_path_that_never_answers_holds_up_nothing() {
        let t = TestDir::new();
        t.write("work/a.txt", b"a");
        t.write("work/b.txt", b"bb");
        let file = list(&t, &["work/a.txt", "dead/file", "work/b.txt"]);
        let mut v = RecentsView::with_looker(Some(file), Looker::new(hanging_look));
        let start = Instant::now();
        while v.loading() {
            v.poll();
        }
        // The whole list is there before any path is looked at.
        assert_eq!(v.rows.len(), 3);
        assert!(v.rows.iter().all(|r| r.here == Here::Unread));
        // Asking returns at once, also for the dead one.
        let asked = Instant::now();
        (0..3).for_each(|i| v.want(i));
        v.send();
        assert!(asked.elapsed() < Duration::from_millis(100));
        while v.rows[0].here.known().is_none() || v.rows[2].here.known().is_none() {
            assert!(
                start.elapsed().as_secs() < 10,
                "the other rows got no answer"
            );
            v.poll();
        }
        assert_eq!(v.rows[0].here, Here::Is(Kind::File, 1));
        assert_eq!(v.rows[2].here, Here::Is(Kind::File, 2));
        assert!(matches!(v.rows[1].here, Here::Asked(_)) && v.waiting());
        // Asked once only; after the wait the screen stops refreshing.
        v.want(1);
        let Here::Asked(when) = v.rows[1].here else {
            panic!("asked again")
        };
        v.rows[1].here = Here::Asked(when - ANSWER_WAIT);
        assert!(!v.waiting());
    }

    #[test]
    fn more_workers_start_when_all_are_stuck() {
        let t = TestDir::new();
        t.write("work/ok.txt", b"ok");
        let mut rels: Vec<String> = (0..WORKERS).map(|i| format!("dead{i}/dead/file")).collect();
        rels.push("work/ok.txt".to_owned());
        let rels: Vec<&str> = rels.iter().map(String::as_str).collect();
        let file = list(&t, &rels);
        let mut v = RecentsView::with_looker(Some(file), Looker::new(hanging_look));
        while v.loading() {
            v.poll();
        }
        (0..rels.len()).for_each(|i| v.want(i));
        v.send();
        // Every worker hangs on a dead path: ok.txt waits in the queue.
        std::thread::sleep(Duration::from_millis(50));
        v.poll();
        assert_eq!(
            (v.looker.workers, v.rows[WORKERS].here.known()),
            (WORKERS, None)
        );
        // Once they count as stuck, more start and ok.txt gets its answer.
        for r in &mut v.rows[..WORKERS] {
            r.here = Here::Asked(Instant::now() - ANSWER_WAIT);
        }
        let start = Instant::now();
        while v.rows[WORKERS].here.known().is_none() {
            assert!(start.elapsed().as_secs() < 10, "no answer for ok.txt");
            v.poll();
        }
        assert_eq!(v.looker.workers, 2 * WORKERS);
        assert_eq!(v.rows[WORKERS].here, Here::Is(Kind::File, 2));
    }
}
