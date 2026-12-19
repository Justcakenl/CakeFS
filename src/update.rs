//! `--check-update` and `--update`: is there a newer release, and replace
//! this program with it. Never automatic, never in the background; the
//! network is only used when the user runs one of these.
//!
//! A release has a `SHA256SUMS` file with lines `<sha256>  <name>`; the
//! program for an architecture is `cakefs-<x.y.z>-<arch>` (a bare
//! binary, nothing to unpack). Downloads go through `curl` (found like
//! the terminal in Files: absolute `PATH` parts only, a safe owner), with
//! fixed arguments and no shell: https only, TLS 1.2 or newer, no
//! redirects, a time and size limit.
//!
//! `--update` replaces the program only after: a question (`y`), a
//! download into a new private file next to it, the SHA-256 check, and
//! `--version` of the new program giving the expected version. Then one
//! log line, an atomic `rename` over the old program and an fsync of the
//! folder. Never as root, never a program under `/usr` (that is the
//! package manager's), never an older or the same version.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::fs::{AtFlags, Mode, OFlags, openat, renameat, unlinkat};

use crate::core::fsops::open_dir_strict;
use crate::core::log::{Edit, Log};
use crate::core::sha256::{Sha256, hex};

/// Where the newest release is.
pub const RELEASES: &str = "https://github.com/Justcakenl/CakeFS/releases/latest/download/";
/// Tests only: a `file:///` folder used instead of [`RELEASES`].
pub const URL_ENV: &str = "CAKEFS_RELEASE_URL";
/// Largest `SHA256SUMS` read.
const MAX_SUMS: u64 = 64 << 10;
/// Largest program downloaded.
const MAX_PROGRAM: u64 = 64 << 20;
/// How long the new program may take to answer `--version`.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// A release version `x.y.z` (numbers only, no leading zeros).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    pub fn parse(text: &str) -> Option<Version> {
        let mut parts = text.split('.');
        let mut n = [0u32; 3];
        for slot in &mut n {
            let p = parts.next()?;
            let digits = !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit());
            if !digits || (p.len() > 1 && p.starts_with('0')) {
                return None;
            }
            *slot = p.parse().ok()?;
        }
        parts.next().is_none().then_some(Version(n[0], n[1], n[2]))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// The program for this architecture in a release.
#[derive(Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub name: String,
    /// Lowercase hex.
    pub sha256: String,
}

/// The one line of `sums` for `arch`. Every line must be exactly
/// `<64 lowercase hex>  <name>` (name: letters, digits, `.`, `_`, `-`);
/// a missing or second program for `arch` is refused.
pub fn pick(sums: &str, arch: &str) -> Result<Release, String> {
    let mut found = Vec::new();
    for (i, line) in sums.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let parsed = line.split_once("  ").filter(|(sha, name)| {
            sha.len() == 64
                && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                && !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        });
        let Some((sha, name)) = parsed else {
            return Err(format!(
                "SHA256SUMS line {} is not '<sha256>  <name>'; refused",
                i + 1
            ));
        };
        let wanted = name
            .strip_prefix("cakefs-")
            .and_then(|rest| rest.strip_suffix(arch))
            .and_then(|rest| rest.strip_suffix('-'));
        let Some(version) = wanted else {
            continue; // another file (the source tarball, another arch)
        };
        let version = Version::parse(version)
            .ok_or_else(|| format!("SHA256SUMS: '{name}' has no valid version; refused"))?;
        found.push(Release {
            version,
            name: name.to_owned(),
            sha256: sha.to_owned(),
        });
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(format!("the release has no program for {arch}")),
        _ => Err(format!(
            "SHA256SUMS lists more than one program for {arch}; refused"
        )),
    }
}

/// The release folder URL and curl's allowed protocol: [`RELEASES`] over
/// https, or (tests) a `file:///` folder from [`URL_ENV`].
fn release_url(env: Option<&OsStr>) -> Result<(String, &'static str), String> {
    let Some(value) = env.filter(|v| !v.is_empty()) else {
        return Ok((RELEASES.to_owned(), "=https"));
    };
    match value.to_str() {
        Some(v) if v.starts_with("file:///") && v.ends_with('/') => Ok((v.to_owned(), "=file")),
        _ => Err(format!(
            "{URL_ENV} may only be a file:/// folder ending in / (for tests)"
        )),
    }
}

/// What the update needs from the system (tests fill it in themselves).
pub struct Setup {
    /// This program.
    pub exe: PathBuf,
    pub path_var: Option<OsString>,
    pub release_env: Option<OsString>,
    pub current: Version,
    pub arch: String,
    /// stdin and stdout are a terminal (the question can be answered).
    pub interactive: bool,
    pub probe_timeout: Duration,
}

impl Setup {
    pub fn from_system() -> Result<Setup, String> {
        let tty = |fd| unsafe { libc::isatty(fd) == 1 };
        Ok(Setup {
            exe: std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?,
            path_var: std::env::var_os("PATH"),
            release_env: std::env::var_os(URL_ENV),
            current: Version::parse(env!("CARGO_PKG_VERSION")).ok_or("bad own version")?,
            arch: std::env::consts::ARCH.to_owned(),
            interactive: tty(0) && tty(1),
            probe_timeout: PROBE_TIMEOUT,
        })
    }

    /// Download `SHA256SUMS` and pick the program for this architecture.
    fn latest(&self) -> Result<(Release, PathBuf, String, &'static str), String> {
        let curl = crate::files::terminal::find_in_path("curl", self.path_var.as_deref())
            .map_err(|e| format!("curl {e}"))?;
        let (base, proto) = release_url(self.release_env.as_deref())?;
        let mut sums = Vec::new();
        fetch(
            &curl,
            &format!("{base}SHA256SUMS"),
            proto,
            MAX_SUMS,
            &mut sums,
        )?;
        let sums = String::from_utf8(sums).map_err(|_| "SHA256SUMS is not text; refused")?;
        Ok((pick(&sums, &self.arch)?, curl, base, proto))
    }
}

/// `--check-update`: only say whether there is a newer release.
pub fn check(setup: &Setup, out: &mut dyn Write) -> Result<(), String> {
    let (latest, ..) = setup.latest()?;
    let text = if latest.version > setup.current {
        format!(
            "cakefs {} is available (you have {}). Run cakefs --update to install it.",
            latest.version, setup.current
        )
    } else {
        format!("cakefs {} is up to date.", setup.current)
    };
    writeln!(out, "{text}").map_err(|e| e.to_string())
}

/// Can the program at `exe` (resolved) be replaced by this user? Not one
/// of the package manager (`/usr`), owned by this user, in a folder that
/// only this user (or root) owns and may change.
pub fn replaceable(exe: &Path) -> Result<(), String> {
    if exe.starts_with("/usr") {
        return Err(format!(
            "{} belongs to the package manager: update it with pacman or your AUR helper",
            exe.display()
        ));
    }
    let me = rustix::process::geteuid().as_raw();
    let meta = std::fs::symlink_metadata(exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    if !meta.is_file() || meta.uid() != me {
        return Err(format!("{} is not your own program file", exe.display()));
    }
    let dir = exe.parent().ok_or("no folder")?;
    let d = std::fs::metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if (d.uid() != me && d.uid() != 0) || d.permissions().mode() & 0o022 != 0 {
        return Err(format!(
            "{} may be changed by other users; not updated there",
            dir.display()
        ));
    }
    Ok(())
}

/// `--update`: ask, download, check, replace (see the module docs).
pub fn update(
    setup: &Setup,
    log: io::Result<Log>,
    answer: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<(), String> {
    let w = |out: &mut dyn Write, text: &str| write!(out, "{text}").map_err(|e| e.to_string());
    if rustix::process::geteuid().is_root() {
        return Err("refusing to update as root".to_owned());
    }
    if !setup.interactive {
        return Err("--update asks before it changes anything: run it in a terminal".to_owned());
    }
    let exe = std::fs::canonicalize(&setup.exe).map_err(|e| format!("this program: {e}"))?;
    replaceable(&exe)?;
    let (latest, curl, base, proto) = setup.latest()?;
    if latest.version <= setup.current {
        return w(out, &format!("cakefs {} is up to date.\n", setup.current));
    }
    w(
        out,
        &format!(
            "New version {} is available (you have {}).\nInstall it to {}? [y/N] ",
            latest.version,
            setup.current,
            exe.display()
        ),
    )?;
    out.flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    answer.read_line(&mut line).map_err(|e| e.to_string())?;
    if !matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        return w(out, "Nothing changed.\n");
    }
    let log = log.map_err(|e| format!("the action log cannot be opened ({e}); nothing changed"))?;
    let (dir, exe_name) = (
        exe.parent().ok_or("no folder")?,
        exe.file_name().ok_or("no name")?,
    );
    let dirfd = open_dir_strict(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut temp = Temp::create(&dirfd, dir)?;
    w(out, &format!("Downloading {}…\n", latest.name))?;
    let mut file = temp.take_file()?;
    let mut sha = Sha256::new();
    let mut sink = HashingWriter {
        file: &mut file,
        sha: &mut sha,
    };
    fetch(
        &curl,
        &format!("{base}{}", latest.name),
        proto,
        MAX_PROGRAM,
        &mut sink,
    )?;
    file.sync_all().map_err(|e| e.to_string())?;
    if hex(&sha.finish()) != latest.sha256 {
        return Err("the download does not match SHA256SUMS; nothing changed".to_owned());
    }
    // Executable only now that it is known to be the released file; the
    // write descriptor is closed before it runs.
    file.set_permissions(std::fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())?;
    drop(file);
    probe(&temp.path, latest.version, setup.probe_timeout)?;
    let planned = log
        .plan_edit(Edit::Update, &exe, None)
        .map_err(|e| format!("the action log cannot be written ({e}); nothing changed"))?;
    let result = renameat(&dirfd, &temp.name, &dirfd, exe_name).map_err(|e| e.to_string());
    if result.is_ok() {
        temp.keep();
        rustix::fs::fsync(&dirfd).map_err(|e| format!("updated, but fsync of the folder: {e}"))?;
    }
    let logged = planned.finish(result.as_ref().map(|_| ()).map_err(String::as_str));
    result.map_err(|e| format!("replacing failed: {e}; nothing changed"))?;
    logged.map_err(|e| format!("updated, but the log could not be finished ({e})"))?;
    w(
        out,
        &format!("Updated to {}: {}\n", latest.version, exe.display()),
    )
}

/// The new program next to the old one (`.cakefs-update-PID`,
/// created new, mode 0600); removed again unless it replaced the old one.
struct Temp<'a> {
    dirfd: &'a std::os::fd::OwnedFd,
    name: OsString,
    path: PathBuf,
    fd: Option<std::os::fd::OwnedFd>,
    kept: bool,
}

impl<'a> Temp<'a> {
    fn create(dirfd: &'a std::os::fd::OwnedFd, dir: &Path) -> Result<Temp<'a>, String> {
        let name = OsString::from(format!(".cakefs-update-{}", std::process::id()));
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = openat(dirfd, &name, flags, Mode::from_raw_mode(0o600))
            .map_err(|e| format!("cannot create the download file in {}: {e}", dir.display()))?;
        Ok(Temp {
            dirfd,
            path: dir.join(&name),
            name,
            fd: Some(fd),
            kept: false,
        })
    }

    /// The only write descriptor (closed before the program runs).
    fn take_file(&mut self) -> Result<std::fs::File, String> {
        self.fd
            .take()
            .map(std::fs::File::from)
            .ok_or_else(|| "no file".to_owned())
    }

    fn keep(mut self) {
        self.kept = true;
    }
}

impl Drop for Temp<'_> {
    fn drop(&mut self) {
        self.fd = None;
        if !self.kept {
            let _ = unlinkat(self.dirfd, &self.name, AtFlags::empty());
        }
    }
}

struct HashingWriter<'a> {
    file: &'a mut std::fs::File,
    sha: &'a mut Sha256,
}

impl Write for HashingWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.write(buf)?;
        self.sha.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Download `url` with curl into `out`: at most `max` bytes, fixed
/// arguments, no shell, no redirects, https only (tests: file only).
/// What curl writes to stderr after the transfer: the address it ended at.
const END_MARK: &str = "@cakefs-end ";

/// Where a download may end after redirects: in tests (`=file`) a
/// `file:///` URL; else https on github.com or one of GitHub's file hosts
/// (`*.githubusercontent.com`), without a user, a port or odd characters.
fn allowed_end(url: &str, proto: &str) -> bool {
    if proto == "=file" {
        return url.starts_with("file:///");
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let plain = host
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
    plain
        && (host == "github.com"
            || host
                .strip_suffix(".githubusercontent.com")
                .is_some_and(|sub| !sub.is_empty()))
}

/// Downloads `url` into `out` with curl: only `proto`, also after a
/// redirect (GitHub sends a release file from another host), at most 5 of
/// them, TLS 1.2+, a time and a size limit. The address it ends at must
/// pass [`allowed_end`]; otherwise the bytes are refused.
fn fetch(curl: &Path, url: &str, proto: &str, max: u64, out: &mut dyn Write) -> Result<(), String> {
    let mut child = Command::new(curl)
        .args(["--proto", proto, "--tlsv1.2", "-fsS"])
        .args(["-L", "--proto-redir", proto, "--max-redirs", "5"])
        .args(["--max-time", "120", "--max-filesize", &max.to_string()])
        .args([
            "-w",
            &format!("%{{stderr}}\n{END_MARK}%{{url_effective}}\n"),
        ])
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start curl: {e}"))?;
    let mut body = child.stdout.take().ok_or("no curl output")?.take(max + 1);
    let copied = io::copy(&mut body, out);
    let too_big = copied.as_ref().is_ok_and(|&n| n > max);
    if too_big || copied.is_err() {
        let _ = child.kill();
    }
    let mut stderr = String::new();
    if let Some(e) = child.stderr.take() {
        let _ = e.take(8192).read_to_string(&mut stderr);
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if too_big {
        return Err(format!("{url} is larger than {} MiB; refused", max >> 20));
    }
    copied.map_err(|e| format!("download of {url}: {e}"))?;
    let (ends, err): (Vec<&str>, Vec<&str>) = stderr
        .lines()
        .filter(|l| !l.trim().is_empty())
        .partition(|l| l.starts_with(END_MARK));
    if !status.success() {
        return Err(format!(
            "download of {url} failed: {}",
            err.join(" ").trim()
        ));
    }
    match ends.last().map(|l| &l[END_MARK.len()..]) {
        Some(end) if allowed_end(end, proto) => Ok(()),
        Some(end) => Err(format!(
            "download of {url} ended at {end}, not at GitHub; refused"
        )),
        None => Err(format!(
            "download of {url}: curl did not say where it ended; refused"
        )),
    }
}

/// Tries of [`retry_busy`] and the pause between them.
const BUSY_TRIES: u32 = 5;
const BUSY_PAUSE: Duration = Duration::from_millis(20);

/// `f`, tried again (at most [`BUSY_TRIES`] times in all, [`BUSY_PAUSE`]
/// apart) only while it fails with "text file busy": a program just
/// written cannot be started while another process started at that moment
/// (another thread's spawn) still holds it open for writing. Any other
/// error is returned at once.
fn retry_busy<T>(mut f: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut tries = 1;
    loop {
        match f() {
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && tries < BUSY_TRIES => {
                tries += 1;
                std::thread::sleep(BUSY_PAUSE);
            }
            done => return done,
        }
    }
}

/// The new program must answer `--version` with `cakefs X` in
/// time (its output is the only thing read; nothing else is given to it).
fn probe(path: &Path, want: Version, timeout: Duration) -> Result<(), String> {
    let mut child = retry_busy(|| {
        Command::new(path)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
    })
    .map_err(|e| format!("the new program does not start ({e}); nothing changed"))?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the new program did not answer --version; nothing changed".into());
            }
        }
    }
    let mut said = String::new();
    if let Some(o) = child.stdout.take() {
        let _ = o.take(256).read_to_string(&mut said);
    }
    if said != format!("cakefs {want}\n") {
        return Err(format!(
            "the new program says {:?}, not version {want}; nothing changed",
            said.trim()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    fn sha(data: &[u8]) -> String {
        let mut s = Sha256::new();
        s.update(data);
        hex(&s.finish())
    }

    #[test]
    fn only_a_busy_program_is_tried_again_and_at_most_five_times() {
        let busy = || io::Error::from_raw_os_error(libc::ETXTBSY);
        // Busy twice, then it starts: three tries.
        let mut n = 0;
        let start = Instant::now();
        let got = retry_busy(|| {
            n += 1;
            if n < 3 { Err(busy()) } else { Ok(n) }
        });
        assert_eq!(got.unwrap(), 3);
        assert!(start.elapsed() >= BUSY_PAUSE * 2, "a pause between tries");
        // Always busy: five tries, then the error itself.
        let mut n = 0;
        let got: io::Result<()> = retry_busy(|| {
            n += 1;
            Err(busy())
        });
        assert_eq!(
            (n, got.unwrap_err().raw_os_error()),
            (5, Some(libc::ETXTBSY))
        );
        // Any other error: one try.
        let mut n = 0;
        let got: io::Result<()> = retry_busy(|| {
            n += 1;
            Err(io::Error::from_raw_os_error(libc::ENOENT))
        });
        assert_eq!(
            (n, got.unwrap_err().raw_os_error()),
            (1, Some(libc::ENOENT))
        );
    }

    #[test]
    fn versions_are_strict_and_ordered() {
        let v = |s| Version::parse(s);
        assert_eq!(v("0.1.0"), Some(Version(0, 1, 0)));
        assert!(v("0.10.0") > v("0.9.9") && v("1.0.0") > v("0.99.99"));
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.2.3-rc1",
            "v1.2.3",
            "1..3",
            "1.2.x",
            "9999999999.0.0",
        ] {
            assert_eq!(v(bad), None, "{bad}");
        }
        assert_eq!(Version(1, 20, 3).to_string(), "1.20.3");
    }

    fn line(name: &str) -> String {
        format!("{}  {name}\n", sha(name.as_bytes()))
    }

    #[test]
    fn exactly_one_program_line_is_taken() {
        let sums = line("cakefs-0.2.0-x86_64")
            + &line("cakefs-0.2.0-aarch64")
            + &line("cakefs-0.2.0.tar.gz");
        let r = pick(&sums, "x86_64").unwrap();
        assert_eq!(
            (r.version, r.name.as_str()),
            (Version(0, 2, 0), "cakefs-0.2.0-x86_64")
        );
        assert_eq!(pick(&sums, "aarch64").unwrap().name, "cakefs-0.2.0-aarch64");
        assert!(pick(&sums, "riscv64").unwrap_err().contains("no program"));
        let double = sums.clone() + &line("cakefs-0.3.0-x86_64");
        assert!(
            pick(&double, "x86_64")
                .unwrap_err()
                .contains("more than one")
        );
        for bad in [
            "abc  cakefs-0.2.0-x86_64\n".to_owned(),
            sums.to_uppercase(),
            sums.replace("  ", " "),
            format!("{}  ../cakefs-0.2.0-x86_64\n", sha(b"")),
            format!("{}  cake fs\n", sha(b"")),
        ] {
            assert!(
                pick(&bad, "x86_64")
                    .unwrap_err()
                    .contains("not '<sha256>  <name>'"),
                "{bad}"
            );
        }
        let bad_version = line("cakefs-0.2-x86_64");
        assert!(
            pick(&bad_version, "x86_64")
                .unwrap_err()
                .contains("no valid version")
        );
    }

    #[test]
    fn only_https_or_a_test_folder() {
        assert_eq!(release_url(None), Ok((RELEASES.to_owned(), "=https")));
        assert!(RELEASES.starts_with("https://"));
        let ok = OsString::from("file:///tmp/rel/");
        assert_eq!(
            release_url(Some(&ok)),
            Ok(("file:///tmp/rel/".to_owned(), "=file"))
        );
        for bad in [
            "https://example.com/",
            "http://x/",
            "file://host/x/",
            "file:///no-slash",
            "/tmp/rel/",
        ] {
            assert!(release_url(Some(OsStr::new(bad))).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_download_may_only_end_at_github_over_https() {
        for ok in [
            "https://github.com/Justcakenl/CakeFS/releases/download/v0.1.0/SHA256SUMS",
            "https://objects.githubusercontent.com/github-production-release-asset/1?x=y",
            "https://release-assets.githubusercontent.com/github-production-release-asset/1",
            "https://github.com",
        ] {
            assert!(allowed_end(ok, "=https"), "{ok}");
        }
        for bad in [
            "http://github.com/x",
            "https://github.com.evil.example/x",
            "https://evil.example/github.com/x",
            "https://evil.example/x.githubusercontent.com/",
            "https://githubusercontent.com/x",
            "https://.githubusercontent.com/x",
            "https://user@github.com/x",
            "https://github.com:8443/x",
            "https://GitHub.com/x",
            "https://evilgithub.com/x",
            "ftp://github.com/x",
            "file:///tmp/x",
            "",
        ] {
            assert!(!allowed_end(bad, "=https"), "{bad}");
        }
        assert!(allowed_end("file:///tmp/rel/SHA256SUMS", "=file"));
        assert!(!allowed_end("https://github.com/x", "=file"));
    }

    #[test]
    fn a_download_that_ends_outside_github_is_refused() {
        if !Path::new("/usr/bin/curl").exists() {
            return;
        }
        let t = TestDir::new();
        let mut s = setup(&t);
        release(&t, "0.2.0", "echo cakefs 0.2.0");
        // A curl that fetches the file but says it ended somewhere else (as
        // a redirect would): the bytes are refused, nothing changes.
        t.write(
            "fakebin/curl",
            b"#!/bin/sh\n/usr/bin/curl \"$@\" 2>/dev/null\necho '@cakefs-end https://github.com.evil.example/x' >&2\n",
        );
        std::fs::set_permissions(
            t.path("fakebin/curl"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        s.path_var = Some(format!("{}:/usr/bin:/bin", t.path("fakebin").display()).into());
        let (r, out) = run(&t, &s, "y\n");
        let err = r.unwrap_err();
        assert!(
            err.contains("ended at https://github.com.evil.example/x, not at GitHub; refused"),
            "{err}"
        );
        assert!(!out.contains("New version"), "{out}");
        assert_eq!(std::fs::read(&s.exe).unwrap(), b"old program");
        assert_eq!(left_in_bin(&t), ["cakefs"]);
        // And one that says nothing about where it ended.
        t.write(
            "fakebin/curl",
            b"#!/bin/sh\n/usr/bin/curl \"$@\" 2>/dev/null\n",
        );
        let err = run(&t, &s, "y\n").0.unwrap_err();
        assert!(
            err.contains("curl did not say where it ended; refused"),
            "{err}"
        );
        assert_eq!(std::fs::read(&s.exe).unwrap(), b"old program");
    }

    #[test]
    fn only_your_own_program_outside_usr() {
        assert!(
            replaceable(Path::new("/usr/bin/cakefs"))
                .unwrap_err()
                .contains("pacman")
        );
        let t = TestDir::new();
        t.write("bin/cakefs", b"old");
        assert_eq!(replaceable(&t.path("bin/cakefs")), Ok(()));
        std::fs::set_permissions(t.path("bin"), std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(
            replaceable(&t.path("bin/cakefs"))
                .unwrap_err()
                .contains("other users")
        );
        std::fs::set_permissions(t.path("bin"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("/bin/sh", t.path("bin/link")).unwrap();
        assert!(
            replaceable(&t.path("bin/link"))
                .unwrap_err()
                .contains("not your own")
        );
    }

    /// `%`-encode a path for a `file://` URL.
    fn file_url(dir: &Path) -> String {
        let mut url = "file://".to_owned();
        for b in dir.as_os_str().as_encoded_bytes() {
            if b.is_ascii_alphanumeric() || b"/._-~".contains(b) {
                url.push(*b as char);
            } else {
                url.push_str(&format!("%{b:02X}"));
            }
        }
        url + "/"
    }

    /// A release folder with a fake program that prints `says`.
    fn release(t: &TestDir, version: &str, says: &str) -> Vec<u8> {
        let program = format!("#!/bin/sh\n{says}\n").into_bytes();
        let name = format!("cakefs-{version}-testarch");
        t.write(&format!("rel/{name}"), &program);
        t.write(
            "rel/SHA256SUMS",
            format!("{}  {name}\n", sha(&program)).as_bytes(),
        );
        program
    }

    fn setup(t: &TestDir) -> Setup {
        t.write("bin/cakefs", b"old program");
        std::fs::set_permissions(t.path("bin/cakefs"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        Setup {
            exe: t.path("bin/cakefs"),
            path_var: Some("/usr/bin:/bin".into()),
            release_env: Some(file_url(&t.path("rel")).into()),
            current: Version(0, 1, 0),
            arch: "testarch".to_owned(),
            interactive: true,
            probe_timeout: Duration::from_millis(500),
        }
    }

    fn run(t: &TestDir, s: &Setup, answer: &str) -> (Result<(), String>, String) {
        let mut out = Vec::new();
        let log = Log::open(&t.path("state/log"), false);
        let r = update(s, log, &mut answer.as_bytes(), &mut out);
        (r, String::from_utf8(out).unwrap())
    }

    fn left_in_bin(t: &TestDir) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(t.path("bin"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn update_replaces_the_program_only_after_every_check() {
        if !Path::new("/usr/bin/curl").exists() {
            return; // curl is needed (file:// only, no network)
        }
        let t = TestDir::new();
        let s = setup(&t);
        let new = release(&t, "0.2.0", "echo cakefs 0.2.0");
        // "n": nothing.
        let (r, out) = run(&t, &s, "n\n");
        assert_eq!(r, Ok(()));
        assert!(
            out.contains("New version 0.2.0 is available (you have 0.1.0)")
                && out.ends_with("Nothing changed.\n")
        );
        assert_eq!(std::fs::read(&s.exe).unwrap(), b"old program");
        // "y": replaced, executable, logged; nothing else left.
        let (r, out) = run(&t, &s, "y\n");
        assert_eq!(r, Ok(()), "{out}");
        assert_eq!(std::fs::read(&s.exe).unwrap(), new);
        let mode = std::fs::metadata(&s.exe).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
        assert_eq!(left_in_bin(&t), ["cakefs"]);
        let log = std::fs::read_to_string(t.path("state/log")).unwrap();
        assert!(
            log.contains(" UPDATE PLAN") && log.contains(" UPDATE OK"),
            "{log}"
        );
        // Same or older release: never installed.
        let mut same = setup(&t);
        same.current = Version(0, 2, 0);
        assert!(run(&t, &same, "y\n").1.contains("is up to date"));
        same.current = Version(0, 3, 0);
        assert!(run(&t, &same, "y\n").1.contains("is up to date"));
        assert_eq!(std::fs::read(&s.exe).unwrap(), b"old program");
        // --check-update only tells.
        let mut out = Vec::new();
        check(&s, &mut out).unwrap();
        assert!(
            String::from_utf8(out)
                .unwrap()
                .starts_with("cakefs 0.2.0 is available")
        );
    }

    #[test]
    fn a_bad_download_or_program_changes_nothing() {
        if !Path::new("/usr/bin/curl").exists() {
            return;
        }
        let t = TestDir::new();
        let s = setup(&t);
        let keep = |t: &TestDir, why: &str, (r, _): (Result<(), String>, String)| {
            assert!(r.as_ref().unwrap_err().contains(why), "{r:?}");
            assert_eq!(std::fs::read(t.path("bin/cakefs")).unwrap(), b"old program");
            assert_eq!(left_in_bin(t), ["cakefs"], "a temp file was left");
        };
        // Changed after the sums were made, or cut off.
        let program = release(&t, "0.2.0", "echo cakefs 0.2.0");
        t.write("rel/cakefs-0.2.0-testarch", b"#!/bin/sh\necho evil\n");
        keep(&t, "does not match SHA256SUMS", run(&t, &s, "y\n"));
        t.write("rel/cakefs-0.2.0-testarch", &program[..program.len() - 3]);
        keep(&t, "does not match SHA256SUMS", run(&t, &s, "y\n"));
        // Missing.
        std::fs::remove_file(t.path("rel/cakefs-0.2.0-testarch")).unwrap();
        keep(&t, "failed", run(&t, &s, "y\n"));
        // Wrong version, or no answer in time.
        release(&t, "0.2.0", "echo cakefs 6.6.6");
        keep(&t, "not version 0.2.0", run(&t, &s, "y\n"));
        release(&t, "0.2.0", "sleep 30");
        let start = Instant::now();
        keep(&t, "did not answer", run(&t, &s, "y\n"));
        assert!(start.elapsed() < Duration::from_secs(5));
        // No terminal, or no log: refused before anything.
        release(&t, "0.2.0", "echo cakefs 0.2.0");
        let mut quiet = setup(&t);
        quiet.interactive = false;
        keep(&t, "run it in a terminal", run(&t, &quiet, "y\n"));
        let mut out = Vec::new();
        let no_log = Err(io::Error::other("disk full"));
        let r = update(&s, no_log, &mut "y\n".as_bytes(), &mut out);
        keep(&t, "action log", (r, String::new()));
        // An https URL from the environment is never used.
        let mut redirected = setup(&t);
        redirected.release_env = Some("https://example.com/".into());
        keep(&t, "file:///", run(&t, &redirected, "y\n"));
    }

    /// `install.sh` in a sandbox HOME against the release folder `rel/`.
    fn install(t: &TestDir, args: &[&str], url: Option<&str>) -> (bool, String) {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("install.sh");
        let rel = file_url(&t.path("rel"));
        let out = Command::new("/bin/sh")
            .arg(script)
            .args(args)
            .env_clear()
            .env("HOME", t.path("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", t.path("fakebin").display()),
            )
            .env(URL_ENV, url.unwrap_or(&rel))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        (out.status.success(), text)
    }

    fn host_release(t: &TestDir, version: &str, says: &str) -> Vec<u8> {
        let program = format!("#!/bin/sh\n{says}\n").into_bytes();
        let name = format!("cakefs-{version}-{}", std::env::consts::ARCH);
        t.write(&format!("rel/{name}"), &program);
        let mut sums = format!(
            "{}  {name}\n{}  cakefs-{version}.tar.gz\n",
            sha(&program),
            sha(b"src")
        );
        for (file, _) in extras() {
            let bytes = format!("{file} of {version}").into_bytes();
            t.write(&format!("rel/{file}"), &bytes);
            sums += &format!("{}  {file}\n", sha(&bytes));
        }
        t.write("rel/SHA256SUMS", sums.as_bytes());
        program
    }

    /// The menu entry and icons install.sh puts in place: (release file,
    /// place under the data folder).
    fn extras() -> Vec<(String, String)> {
        let mut all = vec![(
            "cakefs.desktop".to_owned(),
            "applications/cakefs.desktop".to_owned(),
        )];
        for n in ICON_SIZES {
            all.push((
                format!("cakefs-{n}.png"),
                format!("icons/hicolor/{n}x{n}/apps/cakefs.png"),
            ));
        }
        all
    }

    const ICON_SIZES: [u32; 7] = [16, 32, 48, 64, 128, 256, 512];

    fn data_names(t: &TestDir) -> Vec<String> {
        let share = t.path("home/.local/share");
        extras()
            .into_iter()
            .filter(|(_, rel)| share.join(rel).exists())
            .map(|(_, rel)| rel)
            .collect()
    }

    fn bin_names(t: &TestDir) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(t.path("home/.local/bin"))
            .map(|d| {
                d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[test]
    fn install_script_downloads_only_end_at_github_over_https() {
        let script =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("install.sh"))
                .unwrap();
        let start = script.find("allowed_end() {").unwrap();
        let func = &script[start..start + script[start..].find("\n}\n").unwrap() + 3];
        let ends = |proto: &str, url: &str| {
            Command::new("/bin/sh")
                .args([
                    "-c",
                    &format!("{func}proto='{proto}'; allowed_end \"$1\""),
                    "sh",
                    url,
                ])
                .env_clear()
                .status()
                .unwrap()
                .success()
        };
        for ok in [
            "https://github.com/Justcakenl/CakeFS/releases/download/v0.1.0/SHA256SUMS",
            "https://objects.githubusercontent.com/github-production-release-asset/1?x=y",
            "https://release-assets.githubusercontent.com/github-production-release-asset/1",
            "https://github.com",
        ] {
            assert!(ends("=https", ok), "{ok}");
        }
        for bad in [
            "http://github.com/x",
            "https://github.com.evil.example/x",
            "https://evil.example/github.com/x",
            "https://evil.example/x.githubusercontent.com/",
            "https://githubusercontent.com/x",
            "https://.githubusercontent.com/x",
            "https://user@github.com/x",
            "https://github.com:8443/x",
            "https://GitHub.com/x",
            "https://evilgithub.com/x",
            "ftp://github.com/x",
            "file:///tmp/x",
            "",
        ] {
            assert!(!ends("=https", bad), "{bad}");
        }
        assert!(ends("=file", "file:///tmp/rel/SHA256SUMS"));
        assert!(!ends("=file", "https://github.com/x"));

        // A curl that fetches the file but says it ended elsewhere: refused,
        // nothing installed.
        if !Path::new("/usr/bin/curl").exists()
            || !["x86_64", "aarch64"].contains(&std::env::consts::ARCH)
        {
            return;
        }
        let t = TestDir::new();
        std::fs::create_dir_all(t.path("home")).unwrap();
        host_release(&t, "0.2.0", "echo cakefs 0.2.0");
        t.write(
            "fakebin/curl",
            b"#!/bin/sh\n/usr/bin/curl \"$@\" >/dev/null || exit\nprintf https://github.com.evil.example/x\n",
        );
        std::fs::set_permissions(
            t.path("fakebin/curl"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let (ok, out) = install(&t, &[], None);
        assert!(
            !ok && out.contains(
                "ended at https://github.com.evil.example/x, not at GitHub; nothing changed"
            ),
            "{out}"
        );
        assert!(bin_names(&t).is_empty() && data_names(&t).is_empty());
        assert!(!t.path("home/.local/share/cakefs/installed").exists());
    }

    #[test]
    fn install_script_checks_everything_and_only_touches_its_own_install() {
        let tools = ["/usr/bin/curl", "/usr/bin/sha256sum", "/usr/bin/timeout"];
        if !tools.iter().all(|t| Path::new(t).exists())
            || !["x86_64", "aarch64"].contains(&std::env::consts::ARCH)
        {
            return;
        }
        let t = TestDir::new();
        std::fs::create_dir_all(t.path("home")).unwrap();
        let dest = t.path("home/.local/bin/cakefs");
        let marker = t.path("home/.local/share/cakefs/installed");
        // Bad downloads and bad versions: nothing installed, nothing left.
        host_release(&t, "0.2.0", "echo cakefs 0.2.0");
        let name = format!("rel/cakefs-0.2.0-{}", std::env::consts::ARCH);
        t.write(&name, b"#!/bin/sh\necho evil\n");
        let (ok, out) = install(&t, &[], None);
        assert!(!ok && out.contains("does not match SHA256SUMS"), "{out}");
        assert!(bin_names(&t).is_empty(), "{:?}", bin_names(&t));
        host_release(&t, "0.2.0", "echo cakefs 6.6.6");
        let (ok, out) = install(&t, &[], None);
        assert!(!ok && out.contains("does not say version 0.2.0"), "{out}");
        host_release(&t, "0.2.0", "echo cakefs 0.2.0");
        let (ok, out) = install(&t, &["--version", "0.3.0"], None);
        assert!(!ok && out.contains("has 0.2.0, not 0.3.0"), "{out}");
        let (ok, out) = install(&t, &[], Some("https://example.com/"));
        assert!(!ok && out.contains("file:///"), "{out}");
        assert!(bin_names(&t).is_empty() && !dest.exists());
        // A menu or icon file that is missing or does not match: nothing.
        host_release(&t, "0.2.0", "echo cakefs 0.2.0");
        t.write("rel/cakefs-48.png", b"evil");
        let (ok, out) = install(&t, &[], None);
        assert!(!ok && out.contains("cakefs-48.png does not match"), "{out}");
        let sums = std::fs::read_to_string(t.path("rel/SHA256SUMS")).unwrap();
        let without: String = sums
            .lines()
            .filter(|l| !l.ends_with("  cakefs.desktop"))
            .map(|l| format!("{l}\n"))
            .collect();
        t.write("rel/SHA256SUMS", without.as_bytes());
        let (ok, out) = install(&t, &[], None);
        assert!(
            !ok && out.contains("list cakefs.desktop exactly once"),
            "{out}"
        );
        assert!(bin_names(&t).is_empty() && data_names(&t).is_empty());
        let stage: Vec<_> = std::fs::read_dir(t.path("home/.local/share/cakefs"))
            .unwrap()
            .collect();
        assert!(
            stage.is_empty(),
            "nothing left in the data folder: {stage:?}"
        );
        let program = host_release(&t, "0.2.0", "echo cakefs 0.2.0");
        // Installed: checked file, 0755; the note 0600; PATH hint.
        let (ok, out) = install(&t, &[], None);
        assert!(ok && out.contains("Installed cakefs 0.2.0"), "{out}");
        assert!(out.contains("is not in your PATH"), "{out}");
        assert_eq!(std::fs::read(&dest).unwrap(), program);
        assert_eq!(
            std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(
            std::fs::metadata(&marker).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let note = std::fs::read_to_string(&marker).unwrap();
        assert_eq!(note.lines().next(), Some(sha(&program).as_str()));
        assert_eq!(note.lines().count(), 1 + extras().len(), "{note}");
        assert_eq!(bin_names(&t), ["CakeFS", "cakefs"]);
        let alias = t.path("home/.local/bin/CakeFS");
        assert_eq!(std::fs::read_link(&alias).unwrap(), Path::new("cakefs"));
        let said = Command::new(&alias).arg("--version").output().unwrap();
        assert_eq!(said.stdout, b"cakefs 0.2.0\n");
        assert!(out.contains("CakeFS works too"), "{out}");
        assert!(out.contains("with a menu entry and an icon"), "{out}");
        let share = t.path("home/.local/share");
        for (file, rel) in extras() {
            let placed = share.join(&rel);
            assert_eq!(
                std::fs::read(&placed).unwrap(),
                std::fs::read(t.path(&format!("rel/{file}"))).unwrap()
            );
            assert_eq!(
                std::fs::metadata(&placed).unwrap().permissions().mode() & 0o777,
                0o644,
                "{rel}"
            );
        }
        assert!(!t.path("fakebin/cache-ran").exists(), "no icon cache made");
        // A menu entry someone else put there is never replaced.
        let desktop = share.join("applications/cakefs.desktop");
        t.write("home/.local/share/applications/cakefs.desktop", b"mine");
        let (ok, out) = install(&t, &["--version", "0.2.0"], None);
        assert!(
            !ok && out.contains("cakefs.desktop exists and was not installed"),
            "{out}"
        );
        assert_eq!(std::fs::read(&desktop).unwrap(), b"mine");
        std::fs::remove_file(&desktop).unwrap();
        // An existing icon cache is brought up to date.
        t.write("home/.local/share/icons/hicolor/icon-theme.cache", b"");
        t.write(
            "fakebin/gtk-update-icon-cache",
            b"#!/bin/sh\necho \"$@\" >\"$(dirname \"$0\")/cache-ran\"\n",
        );
        std::fs::set_permissions(
            t.path("fakebin/gtk-update-icon-cache"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let (ok, out) = install(&t, &["--version", "0.2.0"], None);
        assert!(ok, "{out}");
        let ran = std::fs::read_to_string(t.path("fakebin/cache-ran")).unwrap();
        assert_eq!(
            ran.trim(),
            format!("-q -t {}", share.join("icons/hicolor").display())
        );
        // Its own install may be replaced; a changed file may not.
        let (ok, out) = install(&t, &["--version", "0.2.0"], None);
        assert!(ok, "{out}");
        // A CakeFS that is not our link (a file, a link elsewhere) stays.
        std::fs::remove_file(&alias).unwrap();
        for (what, other) in [("file", None), ("link", Some("/usr/bin/true"))] {
            match other {
                None => t.write("home/.local/bin/CakeFS", b"mine"),
                Some(to) => std::os::unix::fs::symlink(to, &alias).unwrap(),
            }
            let untouched = |t: &TestDir| match other {
                None => std::fs::read(t.path("home/.local/bin/CakeFS")).unwrap() == b"mine",
                Some(to) => {
                    std::fs::read_link(t.path("home/.local/bin/CakeFS")).unwrap() == Path::new(to)
                }
            };
            // Installed anyway (program, menu entry, icons); CakeFS kept.
            let (ok, out) = install(&t, &["--version", "0.2.0"], None);
            assert!(
                ok && out.contains("Kept")
                    && out.contains("CakeFS: it is not this script's link to cakefs; use cakefs"),
                "{what}: {out}"
            );
            assert!(!out.contains("CakeFS works too"), "{what}: {out}");
            assert!(untouched(&t) && dest.exists(), "{what}");
            assert_eq!(data_names(&t).len(), extras().len(), "{what}");
            let (ok, out) = install(&t, &["--uninstall"], None);
            assert!(
                ok && out.contains("Kept") && out.contains("CakeFS"),
                "{what}: {out}"
            );
            assert!(untouched(&t) && !dest.exists(), "{what} kept");
            assert_eq!(bin_names(&t), ["CakeFS"], "{what}");
            std::fs::remove_file(&alias).unwrap();
            assert!(install(&t, &[], None).0 && dest.exists());
            assert_eq!(bin_names(&t), ["CakeFS", "cakefs"]);
            std::fs::remove_file(&alias).unwrap();
        }
        // A folder CakeFS that appears between the check and `ln` (a fake
        // `ln` first on PATH makes it just before the real one runs): no
        // link inside it, the install still succeeds.
        t.write(
            "fakebin/ln",
            b"#!/bin/sh\nmkdir \"$HOME/.local/bin/CakeFS\"\nexec /usr/bin/ln \"$@\"\n",
        );
        let fake_ln = t.path("fakebin/ln");
        std::fs::set_permissions(&fake_ln, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (ok, out) = install(&t, &["--version", "0.2.0"], None);
        assert!(ok && out.contains("Kept") && dest.exists(), "{out}");
        assert!(alias.is_dir(), "{out}");
        assert_eq!(
            std::fs::read_dir(&alias).unwrap().count(),
            0,
            "nothing put inside it"
        );
        std::fs::remove_file(&fake_ln).unwrap();
        std::fs::remove_dir(&alias).unwrap();
        assert!(install(&t, &["--version", "0.2.0"], None).0);
        t.write("home/.local/bin/cakefs", b"someone else's");
        let (ok, out) = install(&t, &[], None);
        assert!(
            !ok && out.contains("was not installed by this script"),
            "{out}"
        );
        let (ok, out) = install(&t, &["--uninstall"], None);
        assert!(!ok && out.contains("nothing removed"), "{out}");
        assert_eq!(std::fs::read(&dest).unwrap(), b"someone else's");
        // Uninstall removes only its own install; a changed icon stays.
        std::fs::remove_file(&dest).unwrap();
        assert!(install(&t, &[], None).0);
        t.write(
            "home/.local/share/icons/hicolor/64x64/apps/cakefs.png",
            b"edited",
        );
        let (ok, out) = install(&t, &["--uninstall"], None);
        assert!(ok && out.contains("Removed"), "{out}");
        assert!(
            out.contains("Kept") && out.contains("64x64/apps/cakefs.png"),
            "{out}"
        );
        assert!(!dest.exists() && !marker.exists());
        assert!(bin_names(&t).is_empty(), "{:?}", bin_names(&t));
        assert_eq!(data_names(&t), ["icons/hicolor/64x64/apps/cakefs.png"]);
        assert!(
            t.path("home/.local/share/icons/hicolor/icon-theme.cache")
                .exists()
        );
        // A script cut off halfway does nothing (main runs on the last line).
        let text =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("install.sh"))
                .unwrap();
        let cut = &text[..text.rfind("main \"$@\"").unwrap()];
        let mut sh = Command::new("/bin/sh")
            .env_clear()
            .env("HOME", t.path("home"))
            .env("PATH", "/usr/bin:/bin")
            .env(URL_ENV, file_url(&t.path("rel")))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        sh.stdin.take().unwrap().write_all(cut.as_bytes()).unwrap();
        assert!(sh.wait().unwrap().success());
        assert!(!dest.exists() && bin_names(&t).is_empty());
    }

    /// The menu entry, the icons and every place that lists them agree.
    #[test]
    fn the_menu_entry_and_icons_are_complete_and_listed_everywhere() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let read = |p: &str| std::fs::read_to_string(dir.join(p)).unwrap();
        let desktop = read("packaging/cakefs.desktop");
        for line in [
            "[Desktop Entry]",
            "Type=Application",
            "Name=CakeFS",
            "Exec=cakefs",
            "Icon=cakefs",
            "Terminal=true",
            "Categories=System;FileTools;FileManager;ConsoleOnly;",
        ] {
            assert!(desktop.lines().any(|l| l == line), "{line} missing");
        }
        let validate = Path::new("/usr/bin/desktop-file-validate");
        if validate.exists() {
            let out = Command::new(validate)
                .arg(dir.join("packaging/cakefs.desktop"))
                .output()
                .unwrap();
            assert!(
                out.status.success() && out.stdout.is_empty(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
        }
        for n in ICON_SIZES {
            let png = std::fs::read(dir.join(format!("packaging/icons/cakefs-{n}.png"))).unwrap();
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n") && &png[12..16] == b"IHDR");
            let side = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
            assert_eq!((side(16), side(20)), (n, n), "cakefs-{n}.png");
        }
        for file in ["PKGBUILD", "packaging/aur/PKGBUILD"] {
            assert!(
                read(file).contains("ln -s \"$pkgname\" \"$pkgdir/usr/bin/CakeFS\""),
                "{file} has no CakeFS link"
            );
        }
        // One description everywhere, the file manager first.
        let desc = "Fast terminal file manager and disk usage viewer for Arch Linux";
        assert!(read("Cargo.toml").contains(&format!("description = \"{desc}\"\n")));
        for file in ["PKGBUILD", "packaging/aur/PKGBUILD"] {
            assert!(
                read(file).contains(&format!("pkgdesc=\"{desc}\"\n")),
                "{file}"
            );
        }
        let short = desc.strip_suffix(" for Arch Linux").unwrap();
        assert!(read("packaging/cakefs.desktop").contains(&format!("\nComment={short}\n")));
        // One license everywhere, and the packages ship its text.
        assert!(read("LICENSE").starts_with(
            "                    GNU AFFERO GENERAL PUBLIC LICENSE\n                       Version 3,"
        ));
        assert!(read("Cargo.toml").contains("\nlicense = \"AGPL-3.0-only\"\n"));
        for file in ["PKGBUILD", "packaging/aur/PKGBUILD"] {
            let text = read(file);
            assert!(text.contains("\nlicense=('AGPL-3.0-only')\n"), "{file}");
            assert!(
                text.contains(" \"$pkgdir/usr/share/licenses/$pkgname/LICENSE\"\n"),
                "{file} does not install LICENSE"
            );
        }
        let sizes = ICON_SIZES.map(|n| n.to_string()).join(" ");
        for file in [
            "install.sh",
            "PKGBUILD",
            "packaging/aur/PKGBUILD",
            "scripts/release.sh",
        ] {
            assert!(read(file).contains(&sizes), "{file} lists other icon sizes");
        }
        // The repository is named in one constant here and once per script.
        let repo = RELEASES.trim_end_matches("releases/latest/download/");
        for file in ["install.sh", "PKGBUILD", "packaging/aur/PKGBUILD"] {
            let text = read(file);
            assert_eq!(text.matches("https://github.com/").count(), 1, "{file}");
            assert!(text.contains(repo.trim_end_matches('/')), "{file}");
        }
    }
}
