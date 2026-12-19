//! Action log: `$XDG_STATE_HOME/cakefs/log` (default
//! `~/.local/state/cakefs/log`).
//!
//! Every destructive action is written twice: the intent before it runs
//! ([`Log::plan`], synced to disk) and the outcome after
//! ([`Planned::finish`]). Destructive code can only get a [`Planned`] from a
//! successful `plan`, so if the log cannot be written nothing happens.

use std::ffi::OsString;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Move to the freedesktop trash.
    Trash,
    /// Delete permanently.
    Delete,
    /// Move to another directory or disk.
    Move,
    /// Copy to another directory or disk.
    Copy,
    /// Put an item from the trash back where it was (undo of `Trash`).
    Restore,
    /// Delete an item in the trash for good (with its `.trashinfo`).
    Empty,
}

/// Small changes made from the Files view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Rename,
    NewFolder,
    NewFile,
    /// Add a folder to the pins in the config file.
    Pin,
    /// Remove a folder from the pins in the config file.
    Unpin,
    /// Start a terminal in a folder (`to` = the program).
    Terminal,
    /// Remove a `.trashinfo` that has no item in the trash.
    DropInfo,
    /// Replace this program with a newer release (`--update`).
    Update,
    /// Set one `key = value` line in the config file (`to` = the line).
    Setting,
}

impl Edit {
    fn label(self) -> &'static str {
        match self {
            Edit::Rename => "RENAME",
            Edit::NewFolder => "MKDIR",
            Edit::NewFile => "MKFILE",
            Edit::Pin => "PIN",
            Edit::Unpin => "UNPIN",
            Edit::Terminal => "TERMINAL",
            Edit::DropInfo => "DROPINFO",
            Edit::Update => "UPDATE",
            Edit::Setting => "SETTING",
        }
    }
}

impl Action {
    fn label(self) -> &'static str {
        match self {
            Action::Trash => "TRASH",
            Action::Delete => "DELETE",
            Action::Move => "MOVE",
            Action::Copy => "COPY",
            Action::Restore => "RESTORE",
            Action::Empty => "EMPTY",
        }
    }
}

pub struct Log {
    file: File,
    dry_run: bool,
}

/// An intent that is safely on disk. Required to perform the action; call
/// [`Planned::finish`] with the result afterwards.
#[must_use = "log the outcome with Planned::finish"]
pub struct Planned<'a> {
    log: &'a Log,
    label: &'static str,
    size: u64,
    path: PathBuf,
    to: Option<PathBuf>,
}

/// Actions planned by this program so far (any log): what was found
/// before may have changed since.
static PLANNED: AtomicU64 = AtomicU64::new(0);

/// See [`PLANNED`].
pub fn planned() -> u64 {
    PLANNED.load(Ordering::Relaxed)
}

impl Log {
    /// Open the log at the standard location (see module docs). Tests use
    /// [`Log::open`] on a temp dir and check `default_path` separately.
    #[cfg_attr(test, allow(dead_code))]
    pub fn open_default(dry_run: bool) -> io::Result<Log> {
        // Tests never write the user's real log: an app test that reaches
        // an action through its keys gets this error instead.
        if cfg!(test) {
            return Err(io::Error::other("tests never open the real action log"));
        }
        let path = default_path(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
            .ok_or_else(|| io::Error::other("no HOME: log file location unknown"))?;
        Log::open(&path, dry_run)
    }

    /// Open (create) the log file at `path`, parents with mode 0700.
    pub fn open(path: &Path, dry_run: bool) -> io::Result<Log> {
        if let Some(dir) = path.parent() {
            DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        // O_NOFOLLOW: a symlink planted at the log's place is refused, so
        // the log is never written somewhere else.
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        Ok(Log { file, dry_run })
    }

    pub fn dry_run(&self) -> bool {
        self.dry_run
    }

    /// Record the intent to act on `path` (already checked by the safety
    /// guard) and flush it to disk. An error means: do not act.
    #[cfg(test)]
    pub fn plan(&self, action: Action, path: &Path, size: u64) -> io::Result<Planned<'_>> {
        self.plan_to(action, path, None, size)
    }

    /// Like [`Log::plan`] for a move or copy to `to`. A move within its
    /// own folder is a rename, and is logged as `RENAME`.
    pub fn plan_to(
        &self,
        action: Action,
        path: &Path,
        to: Option<&Path>,
        size: u64,
    ) -> io::Result<Planned<'_>> {
        let renames = action == Action::Move && to.and_then(Path::parent) == path.parent();
        let label = if renames {
            Edit::Rename.label()
        } else {
            action.label()
        };
        self.plan_labeled(label, path, to, size)
    }

    /// Record the intent of a rename (`to` = new path) or of creating
    /// `path`.
    pub fn plan_edit(&self, edit: Edit, path: &Path, to: Option<&Path>) -> io::Result<Planned<'_>> {
        self.plan_labeled(edit.label(), path, to, 0)
    }

    fn plan_labeled(
        &self,
        label: &'static str,
        path: &Path,
        to: Option<&Path>,
        size: u64,
    ) -> io::Result<Planned<'_>> {
        PLANNED.fetch_add(1, Ordering::Relaxed);
        self.write(label, "PLAN", size, None, to, path)?;
        self.file.sync_data()?;
        Ok(Planned {
            log: self,
            label,
            size,
            path: path.to_path_buf(),
            to: to.map(Path::to_path_buf),
        })
    }

    fn write(
        &self,
        label: &str,
        phase: &str,
        size: u64,
        error: Option<&str>,
        to: Option<&Path>,
        path: &Path,
    ) -> io::Result<()> {
        let mut line = timestamp(SystemTime::now());
        if self.dry_run {
            line.push_str(" DRY-RUN");
        }
        line.push_str(&format!(" {label} {phase} size={size}"));
        if let Some(e) = error {
            line.push_str(&format!(" error=\"{}\"", escape(e.as_bytes(), true)));
        }
        if let Some(to) = to {
            let to = escape(to.as_os_str().as_bytes(), true);
            line.push_str(&format!(" to=\"{to}\""));
        }
        line.push_str(" path=");
        line.push_str(&escape(path.as_os_str().as_bytes(), false));
        line.push('\n');
        // One write per line; the file is opened with O_APPEND.
        (&self.file).write_all(line.as_bytes())
    }
}

impl Planned<'_> {
    /// Log the outcome: `Ok` or the error message.
    pub fn finish(self, result: Result<(), &str>) -> io::Result<()> {
        let (phase, error) = match result {
            Ok(()) => ("OK", None),
            Err(e) => ("FAIL", Some(e)),
        };
        let to = self.to.as_deref();
        self.log
            .write(self.label, phase, self.size, error, to, &self.path)?;
        self.log.file.sync_data()
    }
}

/// `$XDG_STATE_HOME/cakefs/log` if that is absolute, else
/// `$HOME/.local/state/cakefs/log`. `None` without a usable HOME.
pub fn default_path(xdg_state_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let state = match xdg_state_home.map(PathBuf::from) {
        Some(x) if x.is_absolute() => x,
        _ => {
            let home = PathBuf::from(home?);
            if !home.is_absolute() {
                return None;
            }
            home.join(".local/state")
        }
    };
    Some(state.join("cakefs/log"))
}

/// Keep each log entry on one line: backslash, control characters and
/// invalid UTF-8 become escapes (`\\`, `\n`, `\x1b`, `\xff`); with `quote`
/// also `"`.
fn escape(bytes: &[u8], quote: bool) -> String {
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' if quote => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                c if c.is_control() => {
                    let mut buf = [0u8; 4];
                    for b in c.encode_utf8(&mut buf).bytes() {
                        out.push_str(&format!("\\x{b:02x}"));
                    }
                }
                c => out.push(c),
            }
        }
        for b in chunk.invalid() {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out
}

/// `2025-12-06T05:46:40Z` (UTC).
fn timestamp(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 to (year, month, day); Howard Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_symlink_at_the_log_path_is_refused() {
        let t = crate::testdir::TestDir::new();
        t.write("elsewhere", b"");
        std::fs::create_dir_all(t.path("state")).unwrap();
        std::os::unix::fs::symlink(t.path("elsewhere"), t.path("state/log")).unwrap();
        assert!(Log::open(&t.path("state/log"), false).is_err());
        assert_eq!(std::fs::read(t.path("elsewhere")).unwrap(), b"");
    }

    #[test]
    fn edits_are_logged_with_their_own_label() {
        let t = crate::testdir::TestDir::new();
        let log = Log::open(&t.path("state/log"), false).unwrap();
        let p = log
            .plan_edit(Edit::Rename, &t.path("a"), Some(&t.path("b\nc")))
            .unwrap();
        p.finish(Ok(())).unwrap();
        log.plan_edit(Edit::NewFolder, &t.path("d"), None)
            .unwrap()
            .finish(Err("exists"))
            .unwrap();
        let text = std::fs::read_to_string(t.path("state/log")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4, "{text}");
        assert!(lines[0].contains(" RENAME PLAN size=0 to=\"") && lines[0].contains("b\\nc"));
        assert!(lines[1].contains(" RENAME OK "));
        assert!(lines[3].contains(" MKDIR FAIL ") && lines[3].contains("error=\"exists\""));
    }
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::time::Duration;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "cakefs-log-{}-{}",
                std::process::id(),
                N.fetch_add(1, Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            TempDir(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn lines(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn plan_then_outcome_in_order() {
        let t = TempDir::new();
        let path = t.0.join("state/cakefs/log");
        let log = Log::open(&path, false).unwrap();
        let p = log
            .plan(Action::Trash, Path::new("/home/me/old file"), 4096)
            .unwrap();
        p.finish(Ok(())).unwrap();
        let p = log.plan(Action::Delete, Path::new("/x"), 1).unwrap();
        p.finish(Err("Permission denied (os error 13)")).unwrap();

        let l = lines(&path);
        assert_eq!(l.len(), 4);
        assert!(
            l[0].ends_with(" TRASH PLAN size=4096 path=/home/me/old file"),
            "{}",
            l[0]
        );
        assert!(l[1].ends_with(" TRASH OK size=4096 path=/home/me/old file"));
        assert!(l[2].ends_with(" DELETE PLAN size=1 path=/x"));
        assert!(
            l[3].ends_with(" DELETE FAIL size=1 error=\"Permission denied (os error 13)\" path=/x")
        );
        assert_eq!(l[0].as_bytes()[19], b'Z');
    }

    #[test]
    fn moves_record_the_destination() {
        let t = TempDir::new();
        let path = t.0.join("log");
        let log = Log::open(&path, false).unwrap();
        log.plan_to(
            Action::Move,
            Path::new("/a b"),
            Some(Path::new("/mnt/x \"y\"")),
            3,
        )
        .unwrap()
        .finish(Ok(()))
        .unwrap();
        let l = lines(&path);
        assert!(
            l[0].ends_with(" MOVE PLAN size=3 to=\"/mnt/x \\\"y\\\"\" path=/a b"),
            "{}",
            l[0]
        );
        assert!(l[1].contains(" MOVE OK size=3 to="));
    }

    #[test]
    fn a_move_within_its_folder_is_logged_as_a_rename() {
        let t = TempDir::new();
        let path = t.0.join("log");
        let log = Log::open(&path, false).unwrap();
        for action in [Action::Move, Action::Copy] {
            log.plan_to(action, Path::new("/d/a"), Some(Path::new("/d/b")), 1)
                .unwrap()
                .finish(Ok(()))
                .unwrap();
        }
        let l = lines(&path);
        let ends = |i: usize, s: &str| assert!(l[i].ends_with(s), "{}", l[i]);
        ends(0, " RENAME PLAN size=1 to=\"/d/b\" path=/d/a");
        ends(1, " RENAME OK size=1 to=\"/d/b\" path=/d/a");
        ends(2, " COPY PLAN size=1 to=\"/d/b\" path=/d/a");
    }

    #[test]
    fn dry_run_is_marked_and_log_appends() {
        let t = TempDir::new();
        let path = t.0.join("log");
        Log::open(&path, false)
            .unwrap()
            .plan(Action::Trash, Path::new("/a"), 0)
            .unwrap()
            .finish(Ok(()))
            .unwrap();
        let log = Log::open(&path, true).unwrap();
        assert!(log.dry_run());
        log.plan(Action::Delete, Path::new("/b"), 0)
            .unwrap()
            .finish(Ok(()))
            .unwrap();
        let l = lines(&path);
        assert_eq!(l.len(), 4, "second open appends");
        assert!(!l[1].contains("DRY-RUN"));
        assert!(l[2].contains(" DRY-RUN DELETE PLAN "));
        assert!(l[3].contains(" DRY-RUN DELETE OK "));
    }

    #[test]
    fn files_are_private() {
        let t = TempDir::new();
        let path = t.0.join("new/dir/log");
        Log::open(&path, false).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&t.0.join("new/dir")), 0o700);
    }

    #[test]
    fn unwritable_log_means_no_plan() {
        // Cannot create the log: no Log, so nothing can be planned.
        if !rustix::process::geteuid().is_root() {
            let t = TempDir::new();
            fs::set_permissions(&t.0, fs::Permissions::from_mode(0o500)).unwrap();
            assert!(Log::open(&t.0.join("sub/log"), false).is_err());
            assert!(Log::open(&t.0.join("log"), false).is_err());
        }
        // Log opens but writing fails (disk full): plan refuses.
        let log = Log::open(Path::new("/dev/full"), false).unwrap();
        assert!(log.plan(Action::Delete, Path::new("/x"), 1).is_err());
    }

    #[test]
    fn tests_never_open_the_real_log() {
        let err = Log::open_default(false).err().expect("refused in tests");
        assert!(err.to_string().contains("tests never"));
    }

    #[test]
    fn default_location_follows_xdg() {
        let p = |x: Option<&str>, h: Option<&str>| {
            default_path(x.map(OsString::from), h.map(OsString::from))
        };
        assert_eq!(
            p(Some("/xdg/state"), Some("/home/me")),
            Some(PathBuf::from("/xdg/state/cakefs/log"))
        );
        assert_eq!(
            p(None, Some("/home/me")),
            Some(PathBuf::from("/home/me/.local/state/cakefs/log"))
        );
        assert_eq!(
            p(Some("relative"), Some("/home/me")),
            Some(PathBuf::from("/home/me/.local/state/cakefs/log")),
            "relative XDG paths are ignored (spec)"
        );
        assert_eq!(p(None, None), None);
        assert_eq!(p(None, Some("relative-home")), None);
    }

    #[test]
    fn paths_and_errors_stay_on_one_line() {
        assert_eq!(escape(b"a b", false), "a b");
        assert_eq!(escape(b"new\nline\ttab", false), "new\\nline\\ttab");
        assert_eq!(escape(b"esc\x1b[31m", false), "esc\\x1b[31m");
        assert_eq!(escape(b"bad\xffutf8", false), "bad\\xffutf8");
        assert_eq!(escape("日本\\".as_bytes(), false), "日本\\\\");
        assert_eq!(escape(b"say \"hi\"", true), "say \\\"hi\\\"");
        assert_eq!(escape(b"say \"hi\"", false), "say \"hi\"");
    }

    #[test]
    fn timestamps_are_utc_iso() {
        let at = |s| timestamp(UNIX_EPOCH + Duration::from_secs(s));
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_765_000_000), "2025-12-06T05:46:40Z");
    }
}
