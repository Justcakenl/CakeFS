//! Pinned folders: the `pin` lines of the config file, in file order. The
//! sidebar lists them under PINNED; `'` opens them as a list where `Enter`
//! goes to a folder and `P` unpins it. `P` in a folder pins it (after a
//! question; written by [`crate::core::config::set_pin`]).
//!
//! Whether a pin is still there is looked at only for pins on screen, by
//! the workers of [`super::look`]: a pin on a dead disk never freezes the
//! screen.

use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::files::views::look::{Here, Looker};

pub struct Pin {
    pub path: PathBuf,
    pub here: Here,
}

#[derive(Default)]
pub struct Pins {
    pub rows: Vec<Pin>,
    looker: Looker,
}

impl Pins {
    pub fn new(paths: Vec<PathBuf>) -> Pins {
        Pins {
            rows: paths
                .into_iter()
                .map(|path| Pin {
                    path,
                    here: Here::Unread,
                })
                .collect(),
            looker: Looker::default(),
        }
    }

    /// The pin for `path` (as stored, or as its real path).
    pub fn find(&self, path: &Path) -> Option<&Path> {
        let real = std::fs::canonicalize(path).ok();
        self.rows
            .iter()
            .map(|p| p.path.as_path())
            .find(|p| *p == path || Some(*p) == real.as_deref())
    }

    /// Pin `i` is on screen: have it looked at, once (queued by
    /// [`Pins::send`] after the frame).
    pub fn want(&mut self, i: usize) {
        if let Some(p) = self.rows.get_mut(i)
            && p.here == Here::Unread
        {
            p.here = Here::Asked(Instant::now());
            self.looker.ask(i, &p.path);
        }
    }

    pub fn send(&mut self) {
        for i in self.looker.send() {
            self.rows[i].here = Here::Unread;
        }
    }

    /// Take the answers. Returns true when one came in.
    pub fn poll(&mut self) -> bool {
        let answers = self.looker.answers(self.rows.iter().map(|p| p.here));
        let changed = !answers.is_empty();
        for (i, here) in answers {
            if let Some(p) = self.rows.get_mut(i) {
                p.here = here;
            }
        }
        changed
    }

    /// A pin on screen waits for its answer (for a short while).
    pub fn waiting(&self) -> bool {
        self.rows.iter().any(|p| p.here.waiting())
    }
}

/// The cursor of the pinned folders list (`'`).
#[derive(Default)]
pub struct PinnedView {
    pub selected: usize,
    /// First shown row (kept by the drawing code).
    pub offset: usize,
    /// Rows per page (set by the drawing code).
    pub page: usize,
}

impl PinnedView {
    pub fn move_by(&mut self, len: usize, delta: isize) -> bool {
        let before = self.selected;
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(len.saturating_sub(1));
        self.selected != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::dir::Kind;
    use crate::testdir::TestDir;

    #[test]
    fn pins_are_looked_at_when_shown_and_found_by_real_path() {
        let t = TestDir::new();
        std::fs::create_dir_all(t.path("a b")).unwrap();
        std::os::unix::fs::symlink(t.path("a b"), t.path("link")).unwrap();
        let mut pins = Pins::new(vec![t.path("a b"), t.path("gone")]);
        assert!(pins.rows.iter().all(|p| p.here == Here::Unread));
        pins.want(0);
        pins.want(1);
        pins.send();
        let start = Instant::now();
        while pins.rows.iter().any(|p| matches!(p.here, Here::Asked(_))) {
            assert!(start.elapsed().as_secs() < 10);
            pins.poll();
        }
        assert!(matches!(pins.rows[0].here, Here::Is(Kind::Dir, _)));
        assert_eq!(pins.rows[1].here, Here::Gone);
        assert_eq!(pins.find(&t.path("link")), Some(t.path("a b").as_path()));
        assert_eq!(pins.find(&t.path("gone")), Some(t.path("gone").as_path()));
        assert_eq!(pins.find(&t.path("other")), None);
        let mut v = PinnedView::default();
        assert!(v.move_by(2, 5) && v.selected == 1 && !v.move_by(2, 1));
    }
}
