//! Desktop helpers: open in the file manager (`o`) and copy a path (`y`).

use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::RwLock;

use crate::storage::browser::Browser;
use crate::storage::tree::Kind;

fn selected_path(b: &Browser) -> Option<(PathBuf, bool)> {
    let n = b.selected_node()?;
    let tree = b.job.lock();
    let path = PathBuf::from(OsStr::from_bytes(&tree.path(n)));
    Some((path, tree.node(n).kind == Kind::Dir))
}

/// Open the selected folder (or the folder containing the selected file)
/// with `xdg-open`. Never waits for the file manager.
pub fn open_selected(b: &Browser) -> Result<String, String> {
    let (path, is_dir) = selected_path(b).ok_or("nothing selected")?;
    let dir = if is_dir {
        path
    } else {
        path.parent().map(PathBuf::from).unwrap_or(path)
    };
    let mut child = Command::new("xdg-open")
        .arg(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start xdg-open: {e}"))?;
    // Reap it in the background so no zombie stays behind.
    std::thread::spawn(move || child.wait());
    Ok(format!("Opened in the file manager: {}", dir.display()))
}

/// `opener = <program>` from the config file (`None`: `xdg-open`).
static OPENER: RwLock<Option<String>> = RwLock::new(None);

/// Use `opener` for files from now on (`None`: `xdg-open`).
pub fn set_opener(opener: Option<String>) {
    if let Ok(mut o) = OPENER.write() {
        *o = opener;
    }
}

/// Open `path` with the opener (`opener = <program>`), else with its
/// default application via `xdg-open`, detached; returns what to say.
/// Never runs anything itself: executable files and `.desktop` launchers
/// are refused (a handler could start them). No shell: the program gets the
/// path as its only argument. The path must be absolute, so it can never be
/// read as an option (`xdg-open` does not accept `--`, nor do all openers).
pub fn open_path(path: &Path) -> Result<String, String> {
    let opener = OPENER.read().ok().and_then(|o| o.clone());
    let (program, note) = choose(path, opener.as_deref(), std::env::var_os("PATH").as_deref())?;
    let name = program.display().to_string();
    let mut child = Command::new(&program)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start {name}: {e}"))?;
    std::thread::spawn(move || child.wait());
    Ok(match (opener, note) {
        // The reason first: a long path is cut at the end of the line.
        (_, Some(note)) => format!("{note}; opened with xdg-open: {}", path.display()),
        (Some(_), None) => format!("Opened with {name}: {}", path.display()),
        (None, None) => format!("Opened: {}", path.display()),
    })
}

/// The program that opens `path`, after the checks: the opener (a program
/// name looked up in `path_var`, or an absolute path; it must pass the
/// terminal's [`check_program`](crate::files::terminal::check_program) and
/// may not be in the folder of `path`), else `xdg-open` with a note why.
fn choose(
    path: &Path,
    opener: Option<&str>,
    path_var: Option<&OsStr>,
) -> Result<(PathBuf, Option<String>), String> {
    use crate::files::terminal::{check_program, find_program, program_text};
    if !path.is_absolute() {
        return Err("Not opened: the path is not absolute.".to_owned());
    }
    if runnable(path) {
        return Err("Not opened: programs and launchers are never started from here.".to_owned());
    }
    let Some(name) = opener else {
        return Ok((PathBuf::from("xdg-open"), None));
    };
    let avoid: Vec<&Path> = path.parent().into_iter().collect();
    let found = program_text(name).map_err(str::to_owned).and_then(|()| {
        if name.starts_with('/') {
            check_program(Path::new(name), &avoid).map(|()| PathBuf::from(name))
        } else {
            find_program(name, path_var, &avoid)
        }
    });
    Ok(match found {
        Ok(program) => (program, None),
        Err(why) => (
            PathBuf::from("xdg-open"),
            Some(format!("The opener {name} {why}")),
        ),
    })
}

/// A file that a handler might run: any execute bit (also behind a
/// symlink) or a `.desktop` launcher.
fn runnable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let launcher = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("desktop"));
    let exec = |m: std::fs::Metadata| m.is_file() && m.permissions().mode() & 0o111 != 0;
    let target_launcher = std::fs::canonicalize(path)
        .ok()
        .and_then(|p| p.extension().map(|e| e.eq_ignore_ascii_case("desktop")))
        .unwrap_or(false);
    launcher
        || target_launcher
        || std::fs::symlink_metadata(path).is_ok_and(exec)
        || std::fs::metadata(path).is_ok_and(exec)
}

/// Copy the selected path to the clipboard: `wl-copy` (Wayland), else the
/// terminal clipboard escape (OSC 52).
pub fn copy_selected_path(b: &Browser) -> Result<String, String> {
    let (path, _) = selected_path(b).ok_or("nothing selected")?;
    copy_text(path.as_os_str())?;
    Ok(format!("Path copied: {}", path.display()))
}

/// Put `text` on the clipboard: `wl-copy` (Wayland), else the terminal
/// clipboard escape (OSC 52).
pub fn copy_text(text: &OsStr) -> Result<(), String> {
    let ok = Command::new("wl-copy")
        .arg("--")
        .arg(text)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        let seq = format!("\x1b]52;c;{}\x07", base64(text.as_bytes()));
        let mut out = std::io::stdout();
        out.write_all(seq.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|e| format!("copying failed: {e}"))?;
    }
    Ok(())
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"/home/me/a b"), "L2hvbWUvbWUvYSBi");
    }

    #[test]
    fn programs_and_launchers_are_never_opened() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let t = crate::testdir::TestDir::new();
        t.write("run.sh", b"#!/bin/sh\n");
        std::fs::set_permissions(t.path("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        t.write("app.desktop", b"[Desktop Entry]\n");
        t.write("app.DESKTOP", b"");
        t.write("notes.txt", b"hi");
        symlink(t.path("run.sh"), t.path("innocent.txt")).unwrap();
        symlink(t.path("app.desktop"), t.path("innocent2.txt")).unwrap();
        for bad in [
            "run.sh",
            "app.desktop",
            "app.DESKTOP",
            "innocent.txt",
            "innocent2.txt",
        ] {
            assert!(runnable(&t.path(bad)), "{bad}");
        }
        assert!(!runnable(&t.path("notes.txt")));
        assert!(!runnable(&t.path("")), "a folder opens in the file manager");
        assert!(open_path(Path::new("relative.txt")).is_err());
        assert!(
            open_path(&t.path("run.sh"))
                .unwrap_err()
                .contains("never started")
        );
        // Also with an opener set: the refusal comes first.
        for bad in ["run.sh", "innocent2.txt"] {
            assert!(
                choose(&t.path(bad), Some("cat"), None)
                    .unwrap_err()
                    .contains("never started")
            );
        }
    }

    /// An opener program in `dir`: writes each argument it gets on a line
    /// of `dir/args`.
    fn fake_opener(t: &crate::testdir::TestDir, dir: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let out = t.path(&format!("{dir}/args"));
        t.write(
            &format!("{dir}/myopen"),
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$@\" > '{}'\n",
                out.display()
            )
            .as_bytes(),
        );
        let p = t.path(&format!("{dir}/myopen"));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn the_opener_is_one_checked_program_else_xdg_open() {
        let t = crate::testdir::TestDir::new();
        t.write("docs/notes.txt", b"hi");
        let file = t.path("docs/notes.txt");
        let bin = fake_opener(&t, "bin");
        let path_var = t.path("bin").into_os_string();
        let path_var = Some(path_var.as_os_str());
        // Not set: xdg-open, no note.
        assert_eq!(
            choose(&file, None, path_var).unwrap(),
            (PathBuf::from("xdg-open"), None)
        );
        // By name (found in PATH) and by absolute path.
        assert_eq!(choose(&file, Some("myopen"), path_var).unwrap().0, bin);
        let abs = bin.to_string_lossy().into_owned();
        assert_eq!(
            choose(&file, Some(&abs), None).unwrap(),
            (bin.clone(), None)
        );
        // Not found, not one program, relative, in the file's own folder:
        // xdg-open, with the reason.
        let in_docs = fake_opener(&t, "docs");
        for (opener, why) in [
            ("nope", "nope is not in PATH"),
            ("myopen --fs", "must be one program"),
            ("bin/myopen", "must be a program name or an absolute path"),
            (
                in_docs.to_str().unwrap(),
                "files from the list are never run",
            ),
        ] {
            let (program, note) = choose(&file, Some(opener), path_var).unwrap();
            assert_eq!(program, PathBuf::from("xdg-open"), "{opener}");
            assert!(note.as_deref().unwrap().contains(why), "{opener}: {note:?}");
        }
    }

    #[test]
    fn the_opener_gets_the_path_as_its_only_argument_without_a_shell() {
        let t = crate::testdir::TestDir::new();
        let name = "a $(touch pwned) `x`; b *.txt";
        t.write(&format!("docs/{name}"), b"hi");
        let file = t.path(&format!("docs/{name}"));
        let bin = fake_opener(&t, "bin");
        set_opener(Some(bin.to_string_lossy().into_owned()));
        let said = open_path(&file);
        set_opener(None);
        assert_eq!(
            said.unwrap(),
            format!("Opened with {}: {}", bin.display(), file.display())
        );
        let out = t.path("bin/args");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !out.exists() && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        let args = std::fs::read_to_string(&out).unwrap();
        assert_eq!(args, format!("1\n{}\n", file.display()));
        assert!(!t.path("docs/pwned").exists() && !t.path("pwned").exists());
    }
}
