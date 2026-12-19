//! Preview pane (`p`, off by default): the start of a text file, the first
//! names in a folder, or what an entry is. Read-only, never run.
//!
//! - A file is opened only if `statx` (no follow) says it is a regular
//!   file, with `O_NOFOLLOW|O_NONBLOCK|O_NOCTTY`, checked again on the open
//!   descriptor; at most 4 KiB is read. A FIFO, device or socket is never
//!   opened; a symlink is shown, not followed.
//! - Text that is not clean UTF-8 or holds a NUL is "binary". Control
//!   characters (also ESC and 0x80-0x9f) and Unicode formatting characters
//!   (bidi overrides, zero-width characters, BOM) become `?`, so a preview
//!   can never move the cursor, change colors or reorder what is shown.
//! - Reading happens on worker threads; the newest request wins. A read
//!   stuck on a dead disk is left behind (at most [`MAX_WORKERS`] threads);
//!   keys never wait for it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rustix::fs::{
    AtFlags, CWD, FileType, Mode, OFlags, RawDir, StatxFlags, openat, readlinkat, statx,
};

use crate::core::fsops::{DIR_FLAGS, NOFOLLOW};
use crate::files::props::mode_text;
use crate::ui::format_size;

/// Most bytes of a file read.
pub const MAX_BYTES: usize = 4096;
/// Most names of a folder shown.
pub const MAX_NAMES: usize = 50;
/// Most reader threads (stuck ones included).
const MAX_WORKERS: usize = 32;
/// A read without an answer for this long counts as stuck.
const STUCK: Duration = Duration::from_secs(1);

/// What the pane shows for one entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// Size, date and rights in one line ("" if unknown).
    /// Size (files), date and rights, as label and value.
    pub facts: Vec<(&'static str, String)>,
    pub body: Body,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// Clean lines of a text file.
    Text(Vec<String>),
    Binary,
    /// The first names (clean, sorted) and whether there are more.
    Folder(Vec<String>, bool),
    /// A symlink and where it points (not followed).
    Link(String),
    /// A FIFO, device or socket: never opened.
    Special(&'static str),
    Problem(String),
}

/// Read the preview of `path`. Pure reading, bounded.
pub fn read(path: &Path) -> Preview {
    let mask = StatxFlags::BASIC_STATS;
    let st = match statx(CWD, path, NOFOLLOW, mask) {
        Ok(st) => st,
        Err(e) => {
            return Preview {
                facts: Vec::new(),
                body: Body::Problem(format!("cannot read it: {e}")),
            };
        }
    };
    let file_type = FileType::from_raw_mode(st.stx_mode.into());
    let date = crate::files::ui::local_time(st.stx_mtime.tv_sec).map_or_else(String::new, |tm| {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min
        )
    });
    let rights = mode_text(u32::from(st.stx_mode) & 0o7777);
    let mut facts = Vec::with_capacity(3);
    if file_type == FileType::RegularFile {
        facts.push(("Size", format_size(st.stx_size)));
    }
    facts.push(("Modified", date));
    facts.push(("Rights", rights));
    let body = match file_type {
        FileType::RegularFile => file_body(path),
        FileType::Directory => folder_body(path),
        FileType::Symlink => match readlinkat(CWD, path, Vec::new()) {
            Ok(t) => Body::Link(clean(&String::from_utf8_lossy(t.as_bytes()))),
            Err(e) => Body::Problem(format!("cannot read the link: {e}")),
        },
        FileType::Fifo => Body::Special("Named pipe (FIFO): not opened"),
        FileType::Socket => Body::Special("Socket: not opened"),
        FileType::BlockDevice | FileType::CharacterDevice => Body::Special("Device: not opened"),
        FileType::Unknown => Body::Special("Unknown type: not opened"),
    };
    Preview { facts, body }
}

fn file_body(path: &Path) -> Body {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let fd = match openat(CWD, path, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(e) => return Body::Problem(format!("cannot open it: {e}")),
    };
    // Swapped since the statx (for a FIFO, say): do not read.
    match statx(&fd, "", AtFlags::EMPTY_PATH, StatxFlags::TYPE) {
        Ok(st) if FileType::from_raw_mode(st.stx_mode.into()) == FileType::RegularFile => {}
        _ => return Body::Problem("it changed meanwhile; not read".to_owned()),
    }
    let mut data = Vec::with_capacity(MAX_BYTES);
    if let Err(e) = std::fs::File::from(fd)
        .take(MAX_BYTES as u64)
        .read_to_end(&mut data)
    {
        return Body::Problem(format!("cannot read it: {e}"));
    }
    match text(&data) {
        Some(t) => Body::Text(t.lines().map(clean).collect()),
        None => Body::Binary,
    }
}

/// `data` as text, or `None` if it looks binary: a NUL, or bytes that are
/// not UTF-8 (a character cut off at the end of the 4 KiB is fine).
fn text(data: &[u8]) -> Option<&str> {
    if data.contains(&0) {
        return None;
    }
    match std::str::from_utf8(data) {
        Ok(t) => Some(t),
        Err(e) if e.error_len().is_none() && data.len() - e.valid_up_to() < 4 => {
            std::str::from_utf8(&data[..e.valid_up_to()]).ok()
        }
        Err(_) => None,
    }
}

fn folder_body(path: &Path) -> Body {
    let fd = match openat(CWD, path, DIR_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(e) => return Body::Problem(format!("cannot open it: {e}")),
    };
    let mut names = Vec::new();
    let mut more = false;
    let mut buf = Vec::with_capacity(16 * 1024);
    let mut iter = RawDir::new(&fd, buf.spare_capacity_mut());
    while let Some(entry) = iter.next() {
        let Ok(entry) = entry else {
            break;
        };
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        if names.len() == MAX_NAMES {
            more = true;
            break;
        }
        let mut shown = clean(&String::from_utf8_lossy(name));
        if entry.file_type() == FileType::Directory {
            shown.push('/');
        }
        names.push(shown);
    }
    names.sort_by_key(|n| n.to_lowercase());
    Body::Folder(names, more)
}

/// `s` with every control character (C0, DEL, C1) and every Unicode
/// formatting character that changes how text reads (bidi embeddings,
/// overrides and isolates, marks, zero-width characters, BOM) as `?`;
/// tabs as four spaces.
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\t' => out.push_str("    "),
            c if c.is_control() => out.push('?'),
            '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{061C}'
            | '\u{FEFF}' => out.push('?'),
            c => out.push(c),
        }
    }
    out
}

/// The newest request, shared with the workers.
#[derive(Default)]
struct Slot {
    job: Option<(u64, PathBuf)>,
    closed: bool,
}

type Shared = Arc<(Mutex<Slot>, Condvar)>;

/// Reads previews on worker threads; the newest request wins.
pub struct Previewer {
    slot: Shared,
    workers: usize,
    tell: Sender<(u64, Preview)>,
    answers: Receiver<(u64, Preview)>,
    /// Request number and path of the newest request, and when it was made.
    asked: Option<(u64, PathBuf, Instant)>,
    /// What is shown: for which path, and the preview.
    pub shown: Option<(PathBuf, Preview)>,
    read: fn(&Path) -> Preview,
}

impl Drop for Previewer {
    fn drop(&mut self) {
        let (lock, wake) = &*self.slot;
        if let Ok(mut s) = lock.lock() {
            s.closed = true;
        }
        wake.notify_all();
    }
}

impl Default for Previewer {
    fn default() -> Self {
        Previewer::with_reader(read)
    }
}

impl Previewer {
    fn with_reader(read: fn(&Path) -> Preview) -> Previewer {
        let (tell, answers) = channel();
        Previewer {
            slot: Shared::default(),
            workers: 0,
            tell,
            answers,
            asked: None,
            shown: None,
            read,
        }
    }

    /// The pane shows `path`: read it unless that is already done or asked.
    pub fn want(&mut self, path: &Path) {
        let shown = self.shown.as_ref().is_some_and(|(p, _)| p == path);
        let asked = self.asked.as_ref().is_some_and(|(_, p, _)| p == path);
        if shown || asked {
            return;
        }
        let n = self.asked.as_ref().map_or(1, |(n, _, _)| n + 1);
        // The last request got no answer for a while: its worker may be
        // stuck on a dead disk. Start another one (up to the limit).
        let stuck = self
            .asked
            .as_ref()
            .is_some_and(|(_, _, t)| t.elapsed() >= STUCK);
        if self.workers == 0 || (stuck && self.workers < MAX_WORKERS) {
            self.start_worker();
        }
        self.asked = Some((n, path.to_owned(), Instant::now()));
        let (lock, wake) = &*self.slot;
        if let Ok(mut s) = lock.lock() {
            s.job = Some((n, path.to_owned()));
        }
        wake.notify_one();
    }

    fn start_worker(&mut self) {
        let (slot, tell, read) = (Arc::clone(&self.slot), self.tell.clone(), self.read);
        let started = std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(move || work(&slot, read, &tell));
        if started.is_ok() {
            self.workers += 1;
        }
    }

    /// Waiting for the newest request (for a short while).
    pub fn waiting(&self) -> bool {
        self.asked
            .as_ref()
            .is_some_and(|(_, _, t)| t.elapsed() < STUCK)
    }

    /// Take the answer to the newest request (older ones are dropped).
    /// Returns true when the pane changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        for (n, preview) in self.answers.try_iter() {
            if let Some((asked, path, _)) = &self.asked
                && *asked == n
            {
                self.shown = Some((path.clone(), preview));
                self.asked = None;
                changed = true;
            }
        }
        changed
    }
}

/// A worker: read the newest request until the pane is gone.
fn work(slot: &Shared, read: fn(&Path) -> Preview, tell: &Sender<(u64, Preview)>) {
    let (lock, wake) = &**slot;
    loop {
        let job = {
            let Ok(mut s) = lock.lock() else { return };
            loop {
                if s.closed {
                    return;
                }
                if let Some(job) = s.job.take() {
                    break job;
                }
                let Ok(next) = wake.wait(s) else { return };
                s = next;
            }
        };
        let (n, path) = job;
        if tell.send((n, read(&path))).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn text_is_cleaned_and_binary_skipped() {
        let t = TestDir::new();
        t.write(
            "a.txt",
            "one\ttab\n\u{1b}[2Jcls\r\nbidi \u{202E}cod.exe\u{202C} \u{200B}zw\u{FEFF}\n\u{9b}c1"
                .as_bytes(),
        );
        let p = read(&t.path("a.txt"));
        assert_eq!(
            p.body,
            Body::Text(vec![
                "one    tab".to_owned(),
                "?[2Jcls".to_owned(),
                "bidi ?cod.exe? ?zw?".to_owned(),
                "?c1".to_owned(),
            ])
        );
        let size = std::fs::metadata(t.path("a.txt")).unwrap().len();
        assert_eq!(p.facts[0], ("Size", format!("{size} B")));
        assert_eq!(p.facts[1].0, "Modified");
        assert!(p.facts[2].1.ends_with(")"), "{:?}", p.facts);
        t.write("nul.bin", b"text\0more");
        t.write("latin.txt", b"caf\xe9 au lait");
        for name in ["nul.bin", "latin.txt"] {
            assert_eq!(read(&t.path(name)).body, Body::Binary, "{name}");
        }
        // A character cut off by the 4 KiB limit is still text.
        let mut big = "a".repeat(MAX_BYTES - 1).into_bytes();
        big.extend_from_slice("é and much more".as_bytes());
        t.write("cut.txt", &big);
        assert!(matches!(read(&t.path("cut.txt")).body, Body::Text(_)));
    }

    #[test]
    fn huge_files_folders_and_special_entries() {
        let t = TestDir::new();
        let f = std::fs::File::create(t.path("huge.txt")).unwrap();
        f.set_len(1 << 30).unwrap(); // a 1 GiB sparse file: NULs
        let start = Instant::now();
        assert_eq!(read(&t.path("huge.txt")).body, Body::Binary);
        t.write("lines.txt", "line\n".repeat(100_000).as_bytes());
        let Body::Text(lines) = read(&t.path("lines.txt")).body else {
            panic!("expected text");
        };
        assert!(lines.len() <= MAX_BYTES / 5 + 1, "only 4 KiB read");
        assert!(start.elapsed() < Duration::from_secs(2));
        // A FIFO is never opened (this would block otherwise).
        rustix::fs::mknodat(
            CWD,
            t.path("fifo"),
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        assert_eq!(
            read(&t.path("fifo")).body,
            Body::Special("Named pipe (FIFO): not opened")
        );
        // A link to the outside: shown, not followed.
        std::os::unix::fs::symlink("/etc/passwd", t.path("link")).unwrap();
        assert_eq!(
            read(&t.path("link")).body,
            Body::Link("/etc/passwd".to_owned())
        );
        // Unreadable: the reason, no hang.
        t.write("secret", b"x");
        std::fs::set_permissions(t.path("secret"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let body = read(&t.path("secret")).body;
        std::fs::set_permissions(t.path("secret"), std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(
            matches!(&body, Body::Problem(p) if p.contains("ermission"))
                || rustix::process::geteuid().is_root(),
            "{body:?}"
        );
        // A big folder: the first 50 names (clean), "more".
        for i in 0..120 {
            t.write(&format!("dir/f{i:03}"), b"");
        }
        t.write("dir/\u{202E}gpj.exe", b"");
        let Body::Folder(names, more) = read(&t.path("dir")).body else {
            panic!("expected a folder");
        };
        assert_eq!((names.len(), more), (MAX_NAMES, true));
        assert!(names.iter().all(|n| !n.contains('\u{202E}')));
        assert!(matches!(read(&t.path("none")).body, Body::Problem(_)));
    }

    /// Like a file on a dead disk: the read never returns.
    fn hanging(path: &Path) -> Preview {
        if path.ends_with("dead") {
            loop {
                std::thread::park();
            }
        }
        Preview {
            facts: Vec::new(),
            body: Body::Text(vec![path.display().to_string()]),
        }
    }

    fn settle(p: &mut Previewer, want: &str) {
        let start = Instant::now();
        while !p
            .shown
            .as_ref()
            .is_some_and(|(path, _)| path.ends_with(want))
        {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no answer for {want}"
            );
            p.poll();
        }
    }

    #[test]
    fn the_newest_request_wins_and_a_stuck_read_holds_up_nothing() {
        let mut p = Previewer::with_reader(hanging);
        p.want(Path::new("/a"));
        p.want(Path::new("/b"));
        settle(&mut p, "b");
        assert_eq!(p.workers, 1);
        // A dead read: the next request after the wait gets a new worker.
        p.want(Path::new("/x/dead"));
        std::thread::sleep(Duration::from_millis(30));
        assert!(!p.poll() && p.waiting());
        if let Some((_, _, t)) = &mut p.asked {
            *t -= STUCK;
        }
        assert!(!p.waiting());
        p.want(Path::new("/c"));
        settle(&mut p, "c");
        assert_eq!(p.workers, 2);
        // Never more than the limit, however many reads hang.
        for i in 0..40 {
            p.want(&PathBuf::from(format!("/{i}/dead")));
            if let Some((_, _, t)) = &mut p.asked {
                *t -= STUCK;
            }
        }
        assert_eq!(p.workers, MAX_WORKERS);
    }
}
