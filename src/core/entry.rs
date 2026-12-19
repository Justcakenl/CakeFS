//! Renaming an entry and creating a new folder or file, inside one folder.
//!
//! Same order as the delete engine: check the name, check both paths with
//! the safety guard, write the intent to the log (synced), then act on a
//! folder descriptor opened without following any symlink. Nothing is ever
//! overwritten: `renameat2(RENAME_NOREPLACE)`, `mkdirat` and
//! `openat(O_CREAT|O_EXCL|O_NOFOLLOW)` fail if the name exists.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use rustix::fs::{Mode, OFlags, RenameFlags, mkdirat, openat, renameat_with, statx};
use rustix::io::Errno;

use crate::core::fsops::{self, NOFOLLOW, STAT_MASK};
use crate::core::log::{Edit, Log};
use crate::core::names;
use crate::core::safety::Guard;

/// What happened when nothing went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    Done,
    /// `--dry-run`: logged, nothing changed.
    DryRun,
}

/// Rename `old` in the folder `dir` (absolute, no symlink in it) to `new`.
pub fn rename(log: &Log, guard: &Guard, dir: &Path, old: &[u8], new: &str) -> Result<Done, String> {
    names::check(new).map_err(|e| format!("Not renamed: {e}."))?;
    if old == new.as_bytes() {
        return Err("Not renamed: the name is the same.".to_owned());
    }
    let from = dir.join(std::ffi::OsStr::from_bytes(old));
    let to = dir.join(new);
    allowed(guard, &from, "Not renamed")?;
    allowed(guard, &to, "Not renamed")?;
    let fd = fsops::open_dir_strict(dir).map_err(|e| format!("Not renamed: {e}."))?;
    statx(&fd, old, NOFOLLOW, STAT_MASK).map_err(|e| format!("Not renamed: {e}."))?;
    exists_check(&fd, new, "Not renamed")?;
    let planned = log
        .plan_edit(Edit::Rename, &from, Some(&to))
        .map_err(|e| format!("Not renamed: the action log does not work ({e})."))?;
    if log.dry_run() {
        logged(planned.finish(Ok(())))?;
        return Ok(Done::DryRun);
    }
    let result = renameat_with(&fd, old, &fd, new, RenameFlags::NOREPLACE).map_err(|e| match e {
        Errno::EXIST => format!("'{new}' already exists; nothing was changed"),
        e => e.to_string(),
    });
    finish(planned, result, "Not renamed")
}

/// Create the folder (`folder`) or empty file `name` in `dir`.
pub fn create(
    log: &Log,
    guard: &Guard,
    dir: &Path,
    name: &str,
    folder: bool,
) -> Result<Done, String> {
    let not = if folder {
        "Folder not created"
    } else {
        "File not created"
    };
    names::check(name).map_err(|e| format!("{not}: {e}."))?;
    let path = dir.join(name);
    allowed(guard, &path, not)?;
    let fd = fsops::open_dir_strict(dir).map_err(|e| format!("{not}: {e}."))?;
    exists_check(&fd, name, not)?;
    let edit = if folder {
        Edit::NewFolder
    } else {
        Edit::NewFile
    };
    let planned = log
        .plan_edit(edit, &path, None)
        .map_err(|e| format!("{not}: the action log does not work ({e})."))?;
    if log.dry_run() {
        logged(planned.finish(Ok(())))?;
        return Ok(Done::DryRun);
    }
    let result = if folder {
        // 0777 minus the umask, like mkdir(1).
        mkdirat(&fd, name, Mode::from_raw_mode(0o777))
    } else {
        let flags =
            OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::WRONLY | OFlags::CLOEXEC;
        openat(&fd, name, flags, Mode::from_raw_mode(0o666)).map(drop)
    }
    .map_err(|e| match e {
        Errno::EXIST => format!("'{name}' already exists; nothing was changed"),
        e => e.to_string(),
    });
    finish(planned, result, not)
}

/// The guard's check, plus: nothing is renamed or created directly in `/`.
/// The guard protects `/` itself and the system trees; this also keeps
/// the other top-level folders (like `/opt`, `/srv`) and new names next to
/// them untouched, whatever the permissions of the user running this.
fn allowed(guard: &Guard, path: &Path, not: &str) -> Result<(), String> {
    let real = guard.check(path).map_err(|r| format!("{not}: {r}."))?;
    if real.parent() == Some(Path::new("/")) {
        return Err(format!("{not}: the top folder / is protected."));
    }
    Ok(())
}

/// A clear message before anything is logged; the kernel still refuses
/// to overwrite if the name appears right after this check.
fn exists_check(fd: &std::os::fd::OwnedFd, name: &str, not: &str) -> Result<(), String> {
    match statx(fd, name, NOFOLLOW, STAT_MASK) {
        Ok(_) => Err(format!("{not}: '{name}' already exists.")),
        Err(Errno::NOENT) => Ok(()),
        Err(e) => Err(format!("{not}: {e}.")),
    }
}

fn finish(
    planned: crate::core::log::Planned<'_>,
    result: Result<(), String>,
    not: &str,
) -> Result<Done, String> {
    let logged_ok = planned.finish(result.as_ref().map(|_| ()).map_err(String::as_str));
    match result {
        Ok(()) => logged(logged_ok).map(|()| Done::Done),
        Err(e) => Err(format!("{not}: {e}.")),
    }
}

/// The action is done; a failing outcome line is reported, not hidden.
fn logged(r: std::io::Result<()>) -> Result<(), String> {
    r.map_err(|e| format!("Done, but the outcome could not be logged: {e}."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn setup(dry_run: bool) -> (TestDir, Log, Guard) {
        let t = TestDir::new();
        fs::create_dir_all(t.path("home/work")).unwrap();
        let log = Log::open(&t.path("state/log"), dry_run).unwrap();
        let guard = Guard::new(&t.path("home"), vec![]);
        (t, log, guard)
    }

    fn log_text(t: &TestDir) -> String {
        fs::read_to_string(t.path("state/log")).unwrap_or_default()
    }

    #[test]
    fn rename_never_overwrites() {
        let (t, log, guard) = setup(false);
        t.write("home/work/a.txt", b"a");
        t.write("home/work/b.txt", b"b");
        let dir = t.path("home/work");
        let e = rename(&log, &guard, &dir, b"a.txt", "b.txt").unwrap_err();
        assert!(e.contains("already exists"), "{e}");
        assert_eq!(fs::read(t.path("home/work/b.txt")).unwrap(), b"b");
        assert!(log_text(&t).is_empty(), "refused before the log");
        assert_eq!(
            rename(&log, &guard, &dir, b"a.txt", "c d.txt"),
            Ok(Done::Done)
        );
        assert_eq!(fs::read(t.path("home/work/c d.txt")).unwrap(), b"a");
        assert!(!t.path("home/work/a.txt").exists());
        let text = log_text(&t);
        assert!(
            text.contains("RENAME PLAN") && text.contains("RENAME OK"),
            "{text}"
        );
        // A dangling symlink is a name that exists too.
        symlink(t.path("nowhere"), t.path("home/work/link")).unwrap();
        assert!(rename(&log, &guard, &dir, b"b.txt", "link").is_err());
        assert!(t.path("home/work/b.txt").exists() && !t.path("nowhere").exists());
    }

    #[test]
    fn bad_names_and_missing_entries_change_nothing() {
        let (t, log, guard) = setup(false);
        t.write("home/work/a.txt", b"a");
        let dir = t.path("home/work");
        for bad in [
            "",
            ".",
            "..",
            "x/y",
            "../a",
            "new\nline",
            "esc\x1b",
            &"x".repeat(256),
        ] {
            assert!(
                rename(&log, &guard, &dir, b"a.txt", bad).is_err(),
                "{bad:?}"
            );
            assert!(create(&log, &guard, &dir, bad, true).is_err(), "{bad:?}");
        }
        assert!(rename(&log, &guard, &dir, b"a.txt", "a.txt").is_err());
        assert!(rename(&log, &guard, &dir, b"gone", "x").is_err());
        assert!(t.path("home/work/a.txt").exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert!(log_text(&t).is_empty());
    }

    #[test]
    fn protected_places_are_refused() {
        let (t, log, guard) = setup(false);
        // The home folder itself cannot be renamed.
        let e = rename(&log, &guard, &t.path(""), b"home", "other").unwrap_err();
        assert!(e.starts_with("Not renamed"), "{e}");
        assert!(t.path("home").exists());
        // Nothing is created or renamed in a system folder.
        assert!(create(&log, &guard, Path::new("/usr"), "new-dir", true).is_err());
        assert!(create(&log, &guard, Path::new("/etc"), "new-file", false).is_err());
        assert!(rename(&log, &guard, Path::new("/usr"), b"share", "x").is_err());
        assert!(!Path::new("/usr/new-dir").exists() && Path::new("/usr/share").exists());
        // A folder path through a symlink is refused.
        symlink(t.path("home/work"), t.path("home/via-link")).unwrap();
        assert!(create(&log, &guard, &t.path("home/via-link"), "x", true).is_err());
        assert!(!t.path("home/work/x").exists());
        assert!(log_text(&t).is_empty());
    }

    #[test]
    fn nothing_is_renamed_or_created_directly_in_the_top_folder() {
        // A dry run would succeed without the check, whatever the
        // permissions: so the refusal comes from the check itself.
        let t = TestDir::new();
        let log = Log::open(&t.path("state/log"), true).unwrap();
        let guard = Guard::new(&t.path("home"), vec![]);
        let top = "the top folder / is protected";
        for (folder, name) in [(true, "sm-new"), (false, "sm-new.txt")] {
            let e = create(&log, &guard, Path::new("/"), name, folder).unwrap_err();
            assert!(e.ends_with(&format!("{top}.")), "{e}");
        }
        // Rename of a top-level folder that is not a system tree, and the
        // same through a `/./` or trailing-slash spelling.
        let e = rename(&log, &guard, Path::new("/"), b"opt", "opt2").unwrap_err();
        assert!(e.contains(top), "{e}");
        let e = rename(&log, &guard, Path::new("/./"), b"srv", "x").unwrap_err();
        assert!(e.contains(top) || e.contains("system folder"), "{e}");
        assert!(log_text(&t).is_empty(), "refused before the log");
        // One level deeper is fine (dry run: nothing changes).
        fs::create_dir_all(t.path("home/work")).unwrap();
        assert_eq!(
            create(&log, &guard, &t.path("home/work"), "x", true),
            Ok(Done::DryRun)
        );
    }

    #[test]
    fn create_folder_and_file_exclusively() {
        let (t, log, guard) = setup(false);
        let dir = t.path("home/work");
        assert_eq!(
            create(&log, &guard, &dir, "New folder", true),
            Ok(Done::Done)
        );
        assert!(t.path("home/work/New folder").is_dir());
        assert_eq!(
            create(&log, &guard, &dir, "notes.txt", false),
            Ok(Done::Done)
        );
        assert_eq!(fs::read(t.path("home/work/notes.txt")).unwrap(), b"");
        assert!(create(&log, &guard, &dir, "notes.txt", false).is_err());
        assert!(create(&log, &guard, &dir, "New folder", false).is_err());
        // A dangling symlink with that name: no file appears at its target.
        symlink(t.path("target"), t.path("home/work/trap")).unwrap();
        assert!(create(&log, &guard, &dir, "trap", false).is_err());
        assert!(!t.path("target").exists());
        let text = log_text(&t);
        assert!(
            text.contains("MKDIR OK") && text.contains("MKFILE OK"),
            "{text}"
        );
    }

    #[test]
    fn dry_run_logs_and_changes_nothing() {
        let (t, log, guard) = setup(true);
        t.write("home/work/a.txt", b"a");
        let dir = t.path("home/work");
        assert_eq!(
            rename(&log, &guard, &dir, b"a.txt", "b.txt"),
            Ok(Done::DryRun)
        );
        assert_eq!(create(&log, &guard, &dir, "f", true), Ok(Done::DryRun));
        assert_eq!(create(&log, &guard, &dir, "g", false), Ok(Done::DryRun));
        assert!(t.path("home/work/a.txt").exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let text = log_text(&t);
        assert_eq!(text.matches("DRY-RUN").count(), 6, "{text}");
    }
}
