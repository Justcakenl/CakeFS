//! Command line parsing (no external parser, to keep the binary small).

use std::ffi::OsString;
use std::path::PathBuf;

use crate::storage::scan::Options;

pub const HELP: &str = "\
CakeFS: a fast terminal file manager with a disk usage view.

Usage: cakefs [OPTIONS] [FOLDER]

  FOLDER                 folder to scan (without FOLDER: the Files view)
  -x, --one-file-system  skip other disks and file systems
      --apparent-size    count file sizes instead of real disk usage
      --dry-run          change nothing: only show and log actions
  -s, --summary          only scan and print the total in bytes (no screen;
                         without FOLDER the current folder)
      --json             with -s: print a JSON report instead (the entries
                         of the folder and the 100 largest files)
  -h, --help             show this help
  -V, --version          show the version
      --check-update     say whether a newer release exists (uses the network)
      --update           install a newer release over this program, after a
                         question (uses the network; not for pacman installs)

Settings (optional): ~/.config/cakefs/config, see the README.
";

#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    pub path: Option<PathBuf>,
    pub opts: Options,
    pub summary: bool,
    /// `--json` (with `-s`): the summary as a JSON report.
    pub json: bool,
    /// Destructive actions only show and log what they would do.
    pub dry_run: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Run(Args),
    Help,
    Version,
    CheckUpdate,
    Update,
}

/// Why the screen does not start for this user: as root a slip could move
/// or delete system files. `-s` only reads, so it still runs.
pub fn root_refusal(summary: bool, is_root: bool) -> Option<&'static str> {
    (is_root && !summary).then_some(
        "refusing to run as root: this program moves and deletes files. \
         Run it as your own user (-s, --help and --version still work).",
    )
}

/// Parse the arguments after the program name.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut opts = Options::default();
    let mut summary = false;
    let mut dry_run = false;
    let mut json = false;
    let mut path: Option<PathBuf> = None;
    let mut only_paths = false;
    for arg in args {
        let is_option = !only_paths && arg.as_encoded_bytes().starts_with(b"-") && arg != "-";
        if !is_option {
            if path.is_some() {
                return Err("give at most one folder".into());
            }
            path = Some(arg.into());
            continue;
        }
        match arg.to_str() {
            Some("--") => only_paths = true,
            Some("-x" | "--one-file-system") => opts.one_file_system = true,
            Some("--apparent-size") => opts.apparent_size = true,
            Some("-s" | "--summary") => summary = true,
            Some("--json") => json = true,
            Some("--dry-run") => dry_run = true,
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("-V" | "--version") => return Ok(Command::Version),
            Some("--check-update") => return Ok(Command::CheckUpdate),
            Some("--update") => return Ok(Command::Update),
            _ => return Err(format!("unknown option: {}", arg.to_string_lossy())),
        }
    }
    if json && !summary {
        return Err("--json only works with -s (--summary)".into());
    }
    Ok(Command::Run(Args {
        path,
        opts,
        summary,
        json,
        dry_run,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_may_only_use_the_summary() {
        assert!(root_refusal(false, true).unwrap().contains("as root"));
        assert_eq!(root_refusal(true, true), None);
        assert_eq!(root_refusal(false, false), None);
        assert_eq!(root_refusal(true, false), None);
    }

    fn p(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    fn run(args: &[&str]) -> Args {
        match p(args) {
            Ok(Command::Run(a)) => a,
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn defaults() {
        let a = run(&[]);
        assert_eq!(a.path, None);
        assert_eq!(a.opts, Options::default());
        assert!(!a.summary);
        assert!(!a.json);
        assert!(!a.dry_run);
    }

    #[test]
    fn all_flags() {
        let a = run(&["-x", "--apparent-size", "-s", "--dry-run", "/tmp"]);
        assert_eq!(a.path, Some(PathBuf::from("/tmp")));
        assert!(a.opts.one_file_system && a.opts.apparent_size && a.summary && a.dry_run);
        let b = run(&["--one-file-system", "--summary"]);
        assert!(b.opts.one_file_system && b.summary);
        let j = run(&["--json", "-s", "/tmp"]);
        assert!(j.json && j.summary);
        assert_eq!(
            p(&["--json", "/tmp"]),
            Err("--json only works with -s (--summary)".into())
        );
    }

    #[test]
    fn help_and_version() {
        assert_eq!(p(&["-h"]), Ok(Command::Help));
        assert_eq!(p(&["--version"]), Ok(Command::Version));
        assert_eq!(p(&["--check-update"]), Ok(Command::CheckUpdate));
        assert_eq!(p(&["--update"]), Ok(Command::Update));
    }

    #[test]
    fn errors() {
        assert!(p(&["--bogus"]).is_err());
        assert!(p(&["a", "b"]).is_err());
    }

    #[test]
    fn double_dash_allows_dash_paths() {
        assert_eq!(run(&["--", "-weird"]).path, Some(PathBuf::from("-weird")));
    }
}
