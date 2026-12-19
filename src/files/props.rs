//! Properties of one entry (`I` in Files): name, place, type, size,
//! rights, owner and group, times, and where a symlink points (shown, never
//! followed). Read-only: nothing is opened or run, no subprocess.
//!
//! The size of a folder is measured only on request (`S`), on a background
//! thread with the Storage scanner (`getdents64` + `statx`, never through a
//! symlink, staying on the folder's disk); `Esc` stops it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::thread::JoinHandle;

use rustix::fs::{CWD, FileType, StatxFlags, StatxTimestamp, readlinkat, statx};

use crate::core::fsops::NOFOLLOW;
use crate::storage::scan::{self, Options, Progress};
use crate::storage::tree::ROOT;
use crate::ui::display_name;

/// Largest `/etc/passwd` or `/etc/group` read for names.
const MAX_ID_FILE: u64 = 1 << 20;

pub struct Props {
    pub path: PathBuf,
    /// Shown name (control characters replaced).
    pub name: String,
    /// Shown folder that holds it.
    pub place: String,
    pub kind: &'static str,
    pub is_dir: bool,
    /// `st_size` (for a symlink: the length of its target).
    pub size: u64,
    /// Permission bits with setuid, setgid and sticky.
    pub mode: u32,
    pub owner: String,
    pub group: String,
    /// Modified, accessed, changed (status) and created, as shown.
    pub times: Vec<(&'static str, String)>,
    /// Where a symlink points (shown, never followed).
    pub target: Option<String>,
    /// Why the entry could not be read.
    pub error: Option<String>,
    pub measure: Option<Measure>,
}

/// A folder size measurement (`S`).
pub struct Measure {
    pub progress: Arc<Progress>,
    job: Option<JoinHandle<Result<(u64, u64), String>>>,
    /// Bytes and items, once done.
    pub result: Option<Result<(u64, u64), String>>,
}

impl Measure {
    pub fn running(&self) -> bool {
        self.job.is_some()
    }
}

impl Drop for Props {
    /// Closing the dialog stops a running measurement.
    fn drop(&mut self) {
        if let Some(m) = &self.measure {
            m.progress.cancel.store(true, Relaxed);
        }
    }
}

impl Props {
    /// Read what `path` is (no follow). Never fails: a problem is shown.
    pub fn read(path: &Path) -> Props {
        let shown = |p: &Path| display_name(p.as_os_str().as_encoded_bytes());
        let mut p = Props {
            path: path.to_owned(),
            name: path
                .file_name()
                .map_or_else(|| "/".to_owned(), |n| shown(n.as_ref())),
            place: path.parent().map_or_else(String::new, shown),
            kind: "",
            is_dir: false,
            size: 0,
            mode: 0,
            owner: String::new(),
            group: String::new(),
            times: Vec::new(),
            target: None,
            error: None,
            measure: None,
        };
        let mask = StatxFlags::BASIC_STATS | StatxFlags::BTIME;
        let st = match statx(CWD, path, NOFOLLOW, mask) {
            Ok(st) => st,
            Err(e) => {
                p.error = Some(format!("cannot read it: {e}"));
                return p;
            }
        };
        let file_type = FileType::from_raw_mode(st.stx_mode.into());
        p.kind = match file_type {
            FileType::Directory => "Folder",
            FileType::RegularFile => "File",
            FileType::Symlink => "Symbolic link",
            FileType::Fifo => "Named pipe (FIFO)",
            FileType::Socket => "Socket",
            FileType::BlockDevice => "Block device",
            FileType::CharacterDevice => "Character device",
            FileType::Unknown => "Unknown",
        };
        p.is_dir = file_type == FileType::Directory;
        p.size = st.stx_size;
        p.mode = u32::from(st.stx_mode) & 0o7777;
        p.owner = id_name(Path::new("/etc/passwd"), st.stx_uid);
        p.group = id_name(Path::new("/etc/group"), st.stx_gid);
        let has = |f: StatxFlags| StatxFlags::from_bits_retain(st.stx_mask).contains(f);
        p.times.push(("Modified", time_text(&st.stx_mtime)));
        p.times.push(("Accessed", time_text(&st.stx_atime)));
        p.times.push(("Changed", time_text(&st.stx_ctime)));
        if has(StatxFlags::BTIME) {
            p.times.push(("Created", time_text(&st.stx_btime)));
        }
        if file_type == FileType::Symlink {
            p.target = Some(match readlinkat(CWD, path, Vec::new()) {
                Ok(t) => display_name(t.as_bytes()),
                Err(e) => format!("(cannot read: {e})"),
            });
        }
        p
    }

    /// `S`: measure the folder in the background (once).
    pub fn start_measure(&mut self) {
        if !self.is_dir || self.measure.as_ref().is_some_and(Measure::running) {
            return;
        }
        let progress = Arc::new(Progress::default());
        let (path, counters) = (self.path.clone(), Arc::clone(&progress));
        let job = std::thread::spawn(move || {
            let opts = Options {
                one_file_system: true,
                apparent_size: true,
            };
            let root = scan::open_root(&path, &opts).map_err(|e| e.to_string())?;
            let tree = scan::scan(root, &opts, &counters);
            let node = tree.node(ROOT);
            Ok((node.size, u64::from(node.items)))
        });
        self.measure = Some(Measure {
            progress,
            job: Some(job),
            result: None,
        });
    }

    pub fn measuring(&self) -> bool {
        self.measure.as_ref().is_some_and(Measure::running)
    }

    /// Take a finished measurement. Returns true while one runs or when it
    /// just ended (the counters change).
    pub fn poll(&mut self) -> bool {
        let Some(m) = self.measure.as_mut() else {
            return false;
        };
        if !m.job.as_ref().is_some_and(JoinHandle::is_finished) {
            return m.running();
        }
        m.result = Some(match m.job.take().map(JoinHandle::join) {
            Some(Ok(r)) => r,
            _ => Err("the measurement failed".to_owned()),
        });
        true
    }
}

/// `rwxr-xr-x (755)`; with setuid, setgid or sticky `rwsr-sr-t (7755)`.
pub fn mode_text(mode: u32) -> String {
    let bit = |b: u32, c: char| if mode & b != 0 { c } else { '-' };
    let exec =
        |x: u32, special: u32, on: char, off: char| match (mode & x != 0, mode & special != 0) {
            (true, true) => on,
            (false, true) => off,
            (true, false) => 'x',
            (false, false) => '-',
        };
    let text: String = [
        bit(0o400, 'r'),
        bit(0o200, 'w'),
        exec(0o100, 0o4000, 's', 'S'),
        bit(0o040, 'r'),
        bit(0o020, 'w'),
        exec(0o010, 0o2000, 's', 'S'),
        bit(0o004, 'r'),
        bit(0o002, 'w'),
        exec(0o001, 0o1000, 't', 'T'),
    ]
    .iter()
    .collect();
    if mode & 0o7000 != 0 {
        format!("{text} ({:04o})", mode & 0o7777)
    } else {
        format!("{text} ({:03o})", mode & 0o777)
    }
}

/// The name for `id` in a passwd- or group-style file (`name:x:id:...`),
/// else the number. Read directly: no NSS, so no network lookup.
fn id_name(file: &Path, id: u32) -> String {
    let text = std::fs::File::open(file).ok().and_then(|f| {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::Read::take(f, MAX_ID_FILE), &mut s).ok()?;
        Some(s)
    });
    match text.as_deref().and_then(|t| lookup(t, id)) {
        Some(name) => format!("{} ({id})", display_name(name.as_bytes())),
        None => id.to_string(),
    }
}

/// The first name with id `id` in passwd/group text.
fn lookup(text: &str, id: u32) -> Option<&str> {
    text.lines().find_map(|line| {
        let mut f = line.split(':');
        let name = f.next()?;
        let found = f.nth(1)?.parse::<u32>().ok()? == id;
        (found && !name.is_empty()).then_some(name)
    })
}

/// `2026-12-11 17:28:05` in local time.
fn time_text(t: &StatxTimestamp) -> String {
    crate::files::ui::local_time(t.tv_sec).map_or_else(
        || t.tv_sec.to_string(),
        |tm| {
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                tm.tm_year + 1900,
                tm.tm_mon + 1,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min,
                tm.tm_sec
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn rights_are_shown_like_ls() {
        assert_eq!(mode_text(0o755), "rwxr-xr-x (755)");
        assert_eq!(mode_text(0o640), "rw-r----- (640)");
        assert_eq!(mode_text(0o4755), "rwsr-xr-x (4755)");
        assert_eq!(mode_text(0o2644), "rw-r-Sr-- (2644)");
        assert_eq!(mode_text(0o1777), "rwxrwxrwt (1777)");
        assert_eq!(mode_text(0o1776), "rwxrwxrwT (1776)");
        assert_eq!(mode_text(0), "--------- (000)");
    }

    #[test]
    fn names_come_from_the_id_files() {
        let text =
            "root:x:0:0::/root:/bin/bash\nme:x:1000:1000::/home/me:/bin/zsh\nbad line\n:x:5:\n";
        assert_eq!(lookup(text, 0), Some("root"));
        assert_eq!(lookup(text, 1000), Some("me"));
        assert_eq!(lookup(text, 5), None, "an empty name is no name");
        assert_eq!(lookup(text, 42), None);
        let t = TestDir::new();
        t.write("passwd", text.as_bytes());
        assert_eq!(id_name(&t.path("passwd"), 1000), "me (1000)");
        assert_eq!(id_name(&t.path("passwd"), 42), "42");
        assert_eq!(id_name(&t.path("none"), 0), "0");
    }

    #[test]
    fn files_links_and_odd_names() {
        let t = TestDir::new();
        t.write("dir/a\nb.txt", b"12345");
        std::fs::set_permissions(
            t.path("dir/a\nb.txt"),
            std::fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        let p = Props::read(&t.path("dir/a\nb.txt"));
        assert_eq!((p.name.as_str(), p.kind, p.size), ("a?b.txt", "File", 5));
        assert_eq!(mode_text(p.mode), "rw-r----- (640)");
        assert!(p.error.is_none() && p.target.is_none() && !p.is_dir);
        assert!(
            p.times.len() >= 3 && p.times[0].1.len() == 19,
            "{:?}",
            p.times
        );
        // A link to the outside: shown, never followed.
        std::os::unix::fs::symlink("/etc/sh\nadow", t.path("dir/link")).unwrap();
        let p = Props::read(&t.path("dir/link"));
        assert_eq!(
            (p.kind, p.target.as_deref()),
            ("Symbolic link", Some("/etc/sh?adow"))
        );
        assert_eq!(p.size, "/etc/sh\nadow".len() as u64);
        assert!(!p.is_dir);
        let p = Props::read(&t.path("dir/none"));
        assert!(p.error.as_deref().unwrap().starts_with("cannot read it"));
        assert_eq!(Props::read(Path::new("/")).name, "/");
    }

    fn finish(p: &mut Props) {
        let start = std::time::Instant::now();
        while p.measuring() {
            assert!(
                start.elapsed().as_secs() < 30,
                "the measurement did not end"
            );
            p.poll();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn folder_size_only_on_request_and_esc_stops_it() {
        let t = TestDir::new();
        for i in 0..20_000 {
            t.write(&format!("big/f{i}"), b"x");
        }
        t.write("big/sub/two", b"22");
        std::os::unix::fs::symlink("/usr", t.path("big/usr-link")).unwrap();
        let mut p = Props::read(&t.path("big"));
        assert!(
            p.is_dir && p.measure.is_none(),
            "nothing measured by itself"
        );
        p.start_measure();
        finish(&mut p);
        let m = p.measure.as_ref().unwrap();
        let (bytes, items) = m.result.clone().unwrap().unwrap();
        // 20,000 + 2 bytes; the link counts as an entry, /usr is not read.
        assert_eq!(items, 20_003);
        assert!(bytes < 20_100 + 4096, "{bytes}: the link was followed?");
        // An unreadable folder inside: counted as an error, not a hang.
        std::fs::create_dir(t.path("big/locked")).unwrap();
        t.write("big/locked/x", b"");
        std::fs::set_permissions(t.path("big/locked"), std::fs::Permissions::from_mode(0o000))
            .unwrap();
        let mut q = Props::read(&t.path("big"));
        q.start_measure();
        finish(&mut q);
        let errors = q.measure.as_ref().unwrap().progress.errors.load(Relaxed);
        std::fs::set_permissions(t.path("big/locked"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        assert!(errors > 0 || rustix::process::geteuid().is_root());
        // Closing (drop) stops a running one.
        let mut r = Props::read(&t.path("big"));
        r.start_measure();
        let progress = Arc::clone(&r.measure.as_ref().unwrap().progress);
        drop(r);
        assert!(progress.cancel.load(Relaxed));
        // A file is never measured.
        let mut f = Props::read(&t.path("big/f1"));
        f.start_measure();
        assert!(f.measure.is_none());
    }
}
