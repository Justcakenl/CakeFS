//! "Open a terminal here" (`t` in Files): start a terminal program in a
//! folder, after a question that shows the exact program.
//!
//! Which program: `terminal = <program>` in the config file, else
//! `$TERMINAL`, else the first of [`KNOWN`] found in `PATH`. A value is one
//! program, never a command line: a value with spaces or other whitespace
//! is refused (there is no shell to split it). A bare name is looked up in
//! `PATH` here (empty and relative `PATH` parts are skipped) and the full
//! path is started. A path must be absolute. The program file (after
//! symlinks) must be a regular, executable file owned by you or root and
//! not writable by group or others, and so must the folder it is in; a
//! program inside the folder the terminal opens in, or the folder shown,
//! is never started (files from the list are never run).
//!
//! Starting: logged first (`TERMINAL`; no log, no start), no arguments,
//! the folder is entered through a descriptor opened without following
//! symlinks, stdin/stdout/stderr to /dev/null, in its own session. In
//! dry-run nothing is started.

use std::ffi::OsStr;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::core::entry::Done;
use crate::core::fsops::open_dir_strict;
use crate::core::log::{Edit, Log};

/// Terminals looked for in `PATH` when nothing is set, in this order.
pub const KNOWN: [&str; 7] = [
    "xdg-terminal-exec",
    "alacritty",
    "ghostty",
    "kitty",
    "foot",
    "wezterm",
    "xterm",
];

/// Longest accepted `terminal` value.
const MAX_LEN: usize = 4096;

/// A `terminal` value (config or `$TERMINAL`) that can name one program:
/// not empty, at most 4096 bytes, no whitespace or control character, a
/// bare name or an absolute path.
pub fn program_text(value: &str) -> Result<(), &'static str> {
    if value.is_empty() {
        return Err("is empty");
    }
    if value.len() > MAX_LEN {
        return Err("is longer than 4096 bytes");
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("must be one program, without arguments or spaces");
    }
    if value.contains('/') && !value.starts_with('/') {
        return Err("must be a program name or an absolute path");
    }
    Ok(())
}

/// The program to start: from the config value, else `$TERMINAL`, else
/// the first known terminal in `path_var`. `avoid`: folders whose programs
/// are never started (the target folder and the folder shown).
pub fn find(
    configured: Option<&str>,
    env_terminal: Option<&OsStr>,
    path_var: Option<&OsStr>,
    avoid: &[&Path],
) -> Result<PathBuf, String> {
    let env = env_terminal.filter(|v| !v.is_empty());
    let (value, source) = match (configured, env) {
        (Some(v), _) => (v.to_owned(), "the config file"),
        (None, Some(v)) => {
            let Some(v) = v.to_str() else {
                return Err("$TERMINAL is not valid UTF-8.".to_owned());
            };
            (v.to_owned(), "$TERMINAL")
        }
        (None, None) => {
            for name in KNOWN {
                if let Ok(p) = in_path(name, path_var, avoid) {
                    return Ok(p);
                }
            }
            return Err(format!(
                "no terminal found in PATH ({}); set `terminal = <program>` in the config file",
                KNOWN.join(", ")
            ));
        }
    };
    program_text(&value).map_err(|why| format!("the terminal in {source} {why}"))?;
    if value.starts_with('/') {
        let p = PathBuf::from(&value);
        check_program(&p, avoid).map_err(|why| format!("{value} (from {source}) {why}"))?;
        Ok(p)
    } else {
        in_path(&value, path_var, avoid).map_err(|why| format!("{value} (from {source}) {why}"))
    }
}

/// `name` looked up in `path_var` like a terminal program (absolute
/// `PATH` parts only; the file must pass [`check_program`]).
pub fn find_in_path(name: &str, path_var: Option<&OsStr>) -> Result<PathBuf, String> {
    in_path(name, path_var, &[])
}

/// `name` looked up in `path_var` like the terminal, never in a folder of
/// `avoid` (the opener: never the folder of the file it opens).
pub fn find_program(
    name: &str,
    path_var: Option<&OsStr>,
    avoid: &[&Path],
) -> Result<PathBuf, String> {
    in_path(name, path_var, avoid)
}

/// The first usable `dir/name` for the absolute, non-empty parts of PATH.
fn in_path(name: &str, path_var: Option<&OsStr>, avoid: &[&Path]) -> Result<PathBuf, String> {
    let mut why = "is not in PATH".to_owned();
    for part in path_var
        .unwrap_or_default()
        .as_bytes()
        .split(|&b| b == b':')
    {
        if !part.starts_with(b"/") {
            continue; // empty or relative: would depend on the folder
        }
        let candidate = Path::new(OsStr::from_bytes(part)).join(name);
        if !candidate.exists() {
            continue;
        }
        match check_program(&candidate, avoid) {
            Ok(()) => return Ok(candidate),
            Err(e) => why = format!("at {}: {e}", candidate.display()),
        }
    }
    Err(why)
}

/// `path` may be started: after symlinks a regular executable file, owned
/// by you or root, not writable by group or others, in a folder with the
/// same owner rule that is not writable by group or others, and not
/// inside any folder of `avoid`.
pub fn check_program(path: &Path, avoid: &[&Path]) -> Result<(), String> {
    let me = rustix::process::geteuid().as_raw();
    let safe_owner = |uid: u32| uid == me || uid == 0;
    let real = std::fs::canonicalize(path).map_err(|e| format!("cannot be found: {e}"))?;
    let meta = std::fs::metadata(&real).map_err(|e| format!("cannot be read: {e}"))?;
    let mode = meta.permissions().mode();
    if !meta.is_file() {
        return Err("is not a regular file".to_owned());
    }
    // Executable for this user (not only for others): asked of the kernel.
    if mode & 0o111 == 0 || rustix::fs::access(&real, rustix::fs::Access::EXEC_OK).is_err() {
        return Err("is not executable".to_owned());
    }
    if !safe_owner(meta.uid()) || mode & 0o022 != 0 {
        return Err("belongs to another user or others may change it".to_owned());
    }
    for file in [path, real.as_path()] {
        let Some(parent) = file.parent() else {
            continue;
        };
        let real_parent = std::fs::canonicalize(parent).map_err(|e| e.to_string())?;
        let dir = std::fs::metadata(&real_parent).map_err(|e| e.to_string())?;
        if !safe_owner(dir.uid()) || dir.permissions().mode() & 0o022 != 0 {
            return Err(format!(
                "is in {}, which another user owns or others may change",
                real_parent.display()
            ));
        }
        for &a in avoid {
            if std::fs::canonicalize(a).is_ok_and(|a| a == real_parent) {
                return Err("is in the folder shown: files from the list are never run".to_owned());
            }
        }
    }
    Ok(())
}

/// Start `program` in `dir`: checked again, logged first, then started in
/// its own session. In dry-run only the log line.
pub fn start(log: &Log, dir: &Path, program: &Path, avoid: &[&Path]) -> Result<Done, String> {
    check_program(program, avoid).map_err(|why| format!("{}: {why}", program.display()))?;
    // Opened without following any symlink; the terminal enters exactly
    // this folder (no second lookup of the path).
    let fd = open_dir_strict(dir).map_err(|e| format!("cannot open the folder: {e}"))?;
    let planned = log
        .plan_edit(Edit::Terminal, dir, Some(program))
        .map_err(|e| format!("the action log cannot be written ({e})"))?;
    if log.dry_run() {
        planned
            .finish(Ok(()))
            .map_err(|e| format!("the action log cannot be written ({e})"))?;
        return Ok(Done::DryRun);
    }
    let raw = fd.as_raw_fd();
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: between fork and exec only async-signal-safe calls (fchdir,
    // setsid) on a descriptor that stays open until `spawn` returns.
    unsafe {
        command.pre_exec(move || {
            if libc::fchdir(raw) != 0 || libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let result = command.spawn();
    drop(fd);
    let failed = result.as_ref().err().map(ToString::to_string);
    let logged = planned.finish(failed.as_deref().map_or(Ok(()), Err));
    let mut child = result.map_err(|e| format!("cannot start it: {e}"))?;
    // Reap it when it ends (no zombie); it outlives this program.
    std::thread::spawn(move || child.wait());
    logged.map_err(|e| format!("started, but the log could not be finished ({e})"))?;
    Ok(Done::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;
    use std::time::{Duration, Instant};

    /// A fake terminal: writes its folder, arguments and session to `out`.
    fn fake(t: &TestDir, at: &str, out: &Path) -> PathBuf {
        let script = format!(
            "#!/bin/sh\n{{ pwd -P; echo \"args=$#\"; cut -d' ' -f6 /proc/$$/stat; }} > '{}.tmp' && mv '{}.tmp' '{}'\n",
            out.display(),
            out.display(),
            out.display()
        );
        t.write(at, script.as_bytes());
        let p = t.path(at);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn wait_for(path: &Path) -> String {
        let start = Instant::now();
        while !path.exists() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the terminal did not run"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        std::fs::read_to_string(path).unwrap()
    }

    fn log(t: &TestDir, dry_run: bool) -> Log {
        Log::open(&t.path("state/log"), dry_run).unwrap()
    }

    #[test]
    fn values_are_one_program() {
        assert_eq!(program_text("alacritty"), Ok(()));
        assert_eq!(
            program_text("/opt/My Term/run").unwrap_err(),
            "must be one program, without arguments or spaces"
        );
        assert!(program_text("kitty -e sh").is_err());
        assert!(program_text("foot\t").is_err());
        assert!(program_text("bin/foot").is_err());
        assert!(program_text("").is_err());
        assert!(program_text(&"a".repeat(MAX_LEN + 1)).is_err());
    }

    #[test]
    fn config_then_terminal_then_path() {
        let t = TestDir::new();
        let out = t.path("out");
        let bin = fake(&t, "bin/Term", &out);
        fake(&t, "bin2/kitty", &out);
        fake(&t, "bin2/foot", &out);
        let path = format!(
            ".:bin::{}:{}",
            t.path("bin").display(),
            t.path("bin2").display()
        );
        let path = Some(OsStr::new(&path));
        // The config wins and keeps its case; then $TERMINAL; then KNOWN.
        assert_eq!(
            find(Some("Term"), Some(OsStr::new("foot")), path, &[]),
            Ok(bin.clone())
        );
        let abs = bin.to_str().unwrap();
        assert_eq!(find(Some(abs), None, None, &[]), Ok(bin.clone()));
        assert_eq!(
            find(None, Some(OsStr::new("foot")), path, &[]),
            Ok(t.path("bin2/foot"))
        );
        assert_eq!(
            find(None, Some(OsStr::new("")), path, &[]),
            Ok(t.path("bin2/kitty"))
        );
        // Relative and empty PATH parts are skipped.
        let rel = Some(OsStr::new("bin:.:"));
        assert!(
            find(Some("Term"), None, rel, &[])
                .unwrap_err()
                .contains("not in PATH")
        );
        let e = find(None, Some(OsStr::new("kitty -e sh")), path, &[]).unwrap_err();
        assert_eq!(
            e,
            "the terminal in $TERMINAL must be one program, without arguments or spaces"
        );
        assert!(
            find(None, None, Some(OsStr::new("/nonexistent")), &[])
                .unwrap_err()
                .starts_with("no terminal found")
        );
    }

    #[test]
    fn unsafe_programs_are_refused() {
        let t = TestDir::new();
        let out = t.path("out");
        let ok = fake(&t, "bin/term", &out);
        assert_eq!(check_program(&ok, &[]), Ok(()));
        // Writable by others, or in a folder others may change.
        let w = fake(&t, "bin/w", &out);
        std::fs::set_permissions(&w, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(
            check_program(&w, &[])
                .unwrap_err()
                .contains("others may change")
        );
        let open = fake(&t, "open/term", &out);
        std::fs::set_permissions(t.path("open"), std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(
            check_program(&open, &[])
                .unwrap_err()
                .contains("others may change")
        );
        // Not executable, a folder, missing.
        t.write("bin/plain", b"x");
        assert_eq!(
            check_program(&t.path("bin/plain"), &[]).unwrap_err(),
            "is not executable"
        );
        // Executable for others, but not for its owner (you).
        let others = fake(&t, "bin/others", &out);
        std::fs::set_permissions(&others, std::fs::Permissions::from_mode(0o611)).unwrap();
        assert_eq!(
            check_program(&others, &[]).unwrap_err(),
            "is not executable"
        );
        std::fs::create_dir(t.path("bin/dir")).unwrap();
        assert_eq!(
            check_program(&t.path("bin/dir"), &[]).unwrap_err(),
            "is not a regular file"
        );
        assert!(check_program(&t.path("bin/none"), &[]).is_err());
        // Never a program from the folder shown, also through a link.
        let list = t.path("bin");
        assert!(
            check_program(&ok, &[&list])
                .unwrap_err()
                .contains("never run")
        );
        std::os::unix::fs::symlink(&ok, t.path("safe-link")).unwrap();
        assert!(
            check_program(&t.path("safe-link"), &[&list])
                .unwrap_err()
                .contains("never run")
        );
        // A link into a folder others may change.
        std::os::unix::fs::symlink(&open, t.path("bin/to-open")).unwrap();
        assert!(
            check_program(&t.path("bin/to-open"), &[])
                .unwrap_err()
                .contains("others may change")
        );
    }

    #[test]
    fn starts_in_the_folder_logged_first_and_dry_run_starts_nothing() {
        let t = TestDir::new();
        let out = t.path("out");
        let term = fake(&t, "bin/term", &out);
        t.write("work/Some Dir/x", b"");
        let dir = t.path("work/Some Dir");
        // Dry-run: logged, nothing started.
        assert_eq!(
            start(&log(&t, true), &dir, &term, &[&dir]),
            Ok(Done::DryRun)
        );
        std::thread::sleep(Duration::from_millis(200));
        assert!(!out.exists(), "dry-run started the program");
        // For real: in the folder, no arguments, its own session.
        assert_eq!(start(&log(&t, false), &dir, &term, &[&dir]), Ok(Done::Done));
        let seen = wait_for(&out);
        let lines: Vec<&str> = seen.lines().collect();
        assert_eq!(
            lines[0],
            std::fs::canonicalize(&dir).unwrap().to_str().unwrap()
        );
        assert_eq!(lines[1], "args=0");
        let my_sid = rustix::process::getsid(None)
            .unwrap()
            .as_raw_nonzero()
            .get();
        assert_ne!(
            lines[2].trim().parse::<i32>().unwrap(),
            my_sid,
            "same session"
        );
        let text = std::fs::read_to_string(t.path("state/log")).unwrap();
        let ours: Vec<&str> = text.lines().filter(|l| l.contains(" TERMINAL ")).collect();
        assert_eq!(ours.len(), 4, "{text}");
        assert!(
            ours[0].contains("DRY-RUN TERMINAL PLAN") && ours[1].contains("DRY-RUN TERMINAL OK")
        );
        assert!(ours[2].contains(" TERMINAL PLAN") && ours[3].contains(" TERMINAL OK"));
        assert!(ours[3].contains(&format!("to=\"{}\"", term.display())));
        // A folder behind a symlink is not entered; nothing is logged.
        std::os::unix::fs::symlink(&dir, t.path("link-dir")).unwrap();
        let e = start(&log(&t, false), &t.path("link-dir"), &term, &[]).unwrap_err();
        assert!(e.starts_with("cannot open the folder"), "{e}");
        // The log cannot be written (a full disk): nothing is started.
        std::fs::remove_file(&out).unwrap();
        let full = Log::open(Path::new("/dev/full"), false).unwrap();
        let e = start(&full, &dir, &term, &[]).unwrap_err();
        assert!(e.contains("action log"), "{e}");
        std::thread::sleep(Duration::from_millis(200));
        assert!(!out.exists(), "started without a log line");
    }
}
