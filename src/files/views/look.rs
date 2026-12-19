//! Looking at paths from a list (recent files, pins) without ever freezing
//! the screen. A path on a dead network or USB disk can hang `statx`, so
//! the looks run on a few worker threads, fed in one batch per frame (one
//! lock, one wake-up). When workers stay stuck, more are started, so the
//! other rows still get their answer; a stuck row just stays unknown.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rustix::fs::{CWD, FileType, statx};

use crate::core::fsops::{NOFOLLOW, STAT_MASK};
use crate::files::dir::Kind;

/// How long the screen keeps refreshing for a row's answer; after that the
/// row stays unknown (its worker may hang forever on a dead disk).
pub const ANSWER_WAIT: Duration = Duration::from_secs(1);
/// Workers started at first; one more per row stuck longer than
/// [`ANSWER_WAIT`], up to [`MAX_WORKERS`].
pub const WORKERS: usize = 4;
const MAX_WORKERS: usize = 32;

/// What is at a row's path now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Here {
    /// Not looked at yet.
    Unread,
    /// Looked at since then; no answer yet.
    Asked(Instant),
    /// Kind and size (never through a symlink).
    Is(Kind, u64),
    /// Nothing there (or no access).
    Gone,
}

impl Here {
    pub fn known(self) -> Option<(Kind, u64)> {
        match self {
            Here::Is(kind, size) => Some((kind, size)),
            _ => None,
        }
    }

    /// Asked, and still worth waiting for.
    pub fn waiting(self) -> bool {
        matches!(self, Here::Asked(t) if t.elapsed() < ANSWER_WAIT)
    }

    /// Asked, and no answer within [`ANSWER_WAIT`].
    fn stuck(self) -> bool {
        matches!(self, Here::Asked(t) if t.elapsed() >= ANSWER_WAIT)
    }
}

/// Paths to look at, shared with the workers; `closed` when the list goes.
#[derive(Default)]
struct Queue {
    jobs: VecDeque<(usize, PathBuf)>,
    closed: bool,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

/// The workers of one list. Rows are numbered by the list; a new list
/// needs a new `Looker` (answers carry row numbers).
pub struct Looker {
    queue: Shared,
    pub(crate) workers: usize,
    /// Rows asked for in this frame, queued together by [`Looker::send`].
    wanted: Vec<(usize, PathBuf)>,
    /// What the workers found: (row, answer).
    tell: Sender<(usize, Here)>,
    answers: Receiver<(usize, Here)>,
    /// Looks at a path (a parameter so tests can make one hang).
    look: fn(&Path) -> Here,
}

impl Drop for Looker {
    /// Idle workers end; a stuck one ends when its `statx` returns.
    fn drop(&mut self) {
        let (lock, wake) = &*self.queue;
        if let Ok(mut q) = lock.lock() {
            q.closed = true;
        }
        wake.notify_all();
    }
}

impl Default for Looker {
    fn default() -> Self {
        Looker::new(look)
    }
}

impl Looker {
    pub fn new(look: fn(&Path) -> Here) -> Looker {
        let (tell, answers) = channel();
        Looker {
            queue: Shared::default(),
            workers: 0,
            wanted: Vec::new(),
            tell,
            answers,
            look,
        }
    }

    /// Row `row` (at `path`) was set to [`Here::Asked`]: queue it with the
    /// next [`Looker::send`].
    pub fn ask(&mut self, row: usize, path: &Path) {
        self.wanted.push((row, path.to_owned()));
    }

    /// Queue the rows asked for in this frame. Returns the rows that could
    /// not be queued (no thread could start): ask again later.
    pub fn send(&mut self) -> Vec<usize> {
        if self.wanted.is_empty() {
            return Vec::new();
        }
        self.start_workers(WORKERS);
        if self.workers == 0 {
            return self.wanted.drain(..).map(|(i, _)| i).collect();
        }
        let (lock, wake) = &*self.queue;
        if let Ok(mut q) = lock.lock() {
            q.jobs.extend(self.wanted.drain(..));
        }
        wake.notify_all();
        Vec::new()
    }

    /// The answers so far, after starting more workers for the rows in
    /// `here` that are stuck.
    pub fn answers(&mut self, here: impl Iterator<Item = Here>) -> Vec<(usize, Here)> {
        if self.workers > 0 {
            let stuck = here.filter(|h| h.stuck()).count();
            self.start_workers((WORKERS + stuck).min(MAX_WORKERS));
        }
        self.answers.try_iter().collect()
    }

    /// Have at least `n` workers.
    fn start_workers(&mut self, n: usize) {
        while self.workers < n {
            let (queue, look, tell) = (Arc::clone(&self.queue), self.look, self.tell.clone());
            let started = std::thread::Builder::new()
                .stack_size(64 << 10)
                .spawn(move || work(&queue, look, &tell));
            if started.is_err() {
                return;
            }
            self.workers += 1;
        }
    }
}

/// A worker: look at queued paths until the list is gone.
fn work(queue: &Shared, look: fn(&Path) -> Here, tell: &Sender<(usize, Here)>) {
    let (lock, wake) = &**queue;
    loop {
        let job = {
            let Ok(mut q) = lock.lock() else { return };
            loop {
                if q.closed {
                    return;
                }
                if let Some(job) = q.jobs.pop_front() {
                    break job;
                }
                let Ok(next) = wake.wait(q) else { return };
                q = next;
            }
        };
        let (i, path) = job;
        if tell.send((i, look(&path))).is_err() {
            return;
        }
    }
}

/// Kind and size of what is at `path` now (no follow).
pub fn look(path: &Path) -> Here {
    let Ok(st) = statx(CWD, path, NOFOLLOW, STAT_MASK) else {
        return Here::Gone;
    };
    let kind = match FileType::from_raw_mode(st.stx_mode.into()) {
        FileType::Directory => Kind::Dir,
        FileType::RegularFile => Kind::File,
        FileType::Symlink => Kind::Symlink,
        _ => Kind::Other,
    };
    Here::Is(kind, st.stx_size)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Like a path on a dead disk: `statx` never returns.
    pub(crate) fn hanging_look(path: &Path) -> Here {
        if path.ends_with("dead/file") {
            loop {
                std::thread::park();
            }
        }
        look(path)
    }
}
