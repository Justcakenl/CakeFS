//! Safety gate for destructive actions. Every path must pass
//! [`Guard::check`] before anything deletes or moves it.
//!
//! Fail closed: if a path cannot be resolved, or the mount table or home
//! directory is unknown, the answer is "no".

use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::core::mounts;

/// System trees: the directory itself and everything inside it is protected.
/// `/bin`, `/sbin`, `/lib` and `/lib64` are symlinks on Arch; their targets
/// are added when the guard is built.
const SYSTEM_TREES: [&str; 13] = [
    "/boot", "/etc", "/usr", "/bin", "/sbin", "/lib", "/lib64", "/var", "/proc", "/sys", "/dev",
    "/run", "/root",
];

/// Why a path may not be deleted or moved.
#[derive(Debug)]
pub enum Refusal {
    NotAbsolute,
    /// `/`, an empty name, or a name ending in `..`.
    NoName,
    /// The parent directory could not be resolved.
    Unresolvable(io::Error),
    /// Inside or equal to a system tree such as `/usr`.
    SystemPath(PathBuf),
    /// The home directory or a mount point itself.
    Protected(PathBuf),
    /// Deleting this would also delete the given protected path.
    ContainsProtected(PathBuf),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NotAbsolute => write!(f, "not a full path"),
            Refusal::NoName => write!(f, "this path has no name to delete"),
            Refusal::Unresolvable(e) => write!(f, "cannot check path: {e}"),
            Refusal::SystemPath(p) => write!(f, "system folder {} is protected", p.display()),
            Refusal::Protected(p) => write!(f, "{} is protected", p.display()),
            Refusal::ContainsProtected(p) => {
                write!(f, "contains the protected folder {}", p.display())
            }
        }
    }
}

#[derive(Debug)]
pub struct Guard {
    /// Protected with everything inside them.
    trees: Vec<PathBuf>,
    /// Protected themselves (and every ancestor), not their contents:
    /// the home directory and all mount points.
    points: Vec<PathBuf>,
}

impl Guard {
    /// The guard for this machine: mount points from `/proc/self/mountinfo`
    /// and the home directory from `$HOME`. Fails if either is unknown.
    pub fn from_system() -> io::Result<Guard> {
        let mounts = mounts::read_mounts()?;
        if mounts.is_empty() {
            return Err(io::Error::other("no mount points found"));
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|h| h.is_absolute())
            .ok_or_else(|| io::Error::other("HOME is not set"))?;
        let mut guard = Guard::new(&home, mounts.into_iter().map(|m| m.mount_point).collect());
        // The action log and its directory may never be deleted.
        if let Some(dir) =
            crate::core::log::default_path(std::env::var_os("XDG_STATE_HOME"), Some(home.into()))
                .as_deref()
                .and_then(Path::parent)
        {
            guard.protect_tree(dir);
        }
        // Every user's home directory, not only the one in $HOME.
        for entry in std::fs::read_dir("/home").into_iter().flatten().flatten() {
            guard.protect_point(&entry.path());
        }
        Ok(guard)
    }

    /// A directory to move or copy into: it must exist and may not be in a
    /// system tree (or the log directory). Home and mount points are fine.
    pub fn check_destination(&self, dir: &Path) -> Result<PathBuf, Refusal> {
        if !dir.is_absolute() {
            return Err(Refusal::NotAbsolute);
        }
        let real = std::fs::canonicalize(dir).map_err(Refusal::Unresolvable)?;
        if !real.is_dir() {
            return Err(Refusal::Unresolvable(io::Error::other("not a folder")));
        }
        if let Some(tree) = self.trees.iter().find(|t| real.starts_with(t)) {
            return Err(Refusal::SystemPath(tree.clone()));
        }
        Ok(real)
    }

    /// Also protect `path` and everything inside it.
    pub fn protect_tree(&mut self, path: &Path) {
        add_with_canonical(&mut self.trees, path);
    }

    /// Also protect `path` itself (and every directory containing it).
    pub fn protect_point(&mut self, path: &Path) {
        add_with_canonical(&mut self.points, path);
    }

    /// A guard with the fixed system trees plus `home` and `mount_points`.
    pub fn new(home: &Path, mount_points: Vec<PathBuf>) -> Guard {
        let mut trees: Vec<PathBuf> = Vec::new();
        for t in SYSTEM_TREES {
            add_with_canonical(&mut trees, Path::new(t));
        }
        let mut points = vec![PathBuf::from("/")];
        add_with_canonical(&mut points, home);
        for m in &mount_points {
            add_with_canonical(&mut points, m);
        }
        Guard { trees, points }
    }

    /// Check `path` and return the path to act on: the parent directories
    /// resolved (symlinks and `..` removed) and the last component kept as
    /// is, so a symlink is the link itself, never its target. Destructive
    /// code must use the returned path, not the original.
    pub fn check(&self, path: &Path) -> Result<PathBuf, Refusal> {
        if !path.is_absolute() {
            return Err(Refusal::NotAbsolute);
        }
        let resolved = resolve_parent(path)?;
        if let Some(tree) = self.trees.iter().find(|t| resolved.starts_with(t)) {
            return Err(Refusal::SystemPath(tree.clone()));
        }
        if let Some(p) = self.points.iter().find(|p| **p == resolved) {
            return Err(Refusal::Protected(p.clone()));
        }
        let all = self.trees.iter().chain(&self.points);
        if let Some(p) = all.into_iter().find(|p| p.starts_with(&resolved)) {
            return Err(Refusal::ContainsProtected(p.clone()));
        }
        Ok(resolved)
    }
}

/// Resolve `path` like [`Guard::check`] (parents resolved, last component
/// kept) without the protection rules; for reading only (copy source).
pub fn resolve(path: &Path) -> Result<PathBuf, Refusal> {
    if !path.is_absolute() {
        return Err(Refusal::NotAbsolute);
    }
    resolve_parent(path)
}

fn add_with_canonical(list: &mut Vec<PathBuf>, path: &Path) {
    list.push(path.to_path_buf());
    if let Ok(real) = std::fs::canonicalize(path)
        && real != path
    {
        list.push(real);
    }
}

/// `canonicalize(parent) + last component`, without touching the last
/// component. Rejects names that would climb up (`..`).
fn resolve_parent(path: &Path) -> Result<PathBuf, Refusal> {
    // `components()` drops `.` and trailing slashes; `..` stays.
    let last = path.components().next_back();
    let name: &OsStr = match last {
        Some(Component::Normal(name)) => name,
        _ => return Err(Refusal::NoName),
    };
    let parent = path.parent().ok_or(Refusal::NoName)?;
    let parent = std::fs::canonicalize(parent).map_err(Refusal::Unresolvable)?;
    Ok(parent.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    /// Throwaway directory under `$TMPDIR` (canonical), removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "cakefs-safety-{}-{}",
                std::process::id(),
                N.fetch_add(1, Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            TempDir(fs::canonicalize(path).unwrap())
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Guard with a fake home and fake mount points inside a temp dir, plus
    /// the real system trees.
    fn guard(t: &TempDir) -> Guard {
        fs::create_dir_all(t.0.join("home/me/docs")).unwrap();
        fs::create_dir_all(t.0.join("mnt/disk/stuff")).unwrap();
        Guard::new(&t.0.join("home/me"), vec![t.0.join("mnt/disk")])
    }

    fn refused(g: &Guard, p: impl AsRef<Path>) -> bool {
        g.check(p.as_ref()).is_err()
    }

    #[test]
    fn system_paths_and_their_contents_are_refused() {
        let t = TempDir::new();
        let g = guard(&t);
        for p in [
            "/",
            "/boot",
            "/etc",
            "/usr",
            "/bin",
            "/sbin",
            "/lib",
            "/lib64",
            "/var",
            "/etc/passwd",
            "/usr/bin/ls",
            "/usr/lib/libc.so.6",
            "/var/cache/pacman/pkg",
            "/boot/vmlinuz-linux",
            "/proc/1",
            "/root/.bashrc",
            "/usr/",
            "/etc/.",
        ] {
            assert!(refused(&g, p), "{p} must be refused");
        }
    }

    #[test]
    fn symlinked_system_dirs_are_refused_by_target_too() {
        let g = Guard::new(Path::new("/nonexistent-home"), vec![]);
        // On Arch /bin -> usr/bin; both spellings are covered.
        assert!(matches!(
            g.check(Path::new("/bin/ls")),
            Err(Refusal::SystemPath(_))
        ));
        assert!(refused(&g, "/usr/bin"));
    }

    #[test]
    fn home_mount_points_and_their_parents_are_refused() {
        let t = TempDir::new();
        let g = guard(&t);
        assert!(matches!(
            g.check(&t.0.join("home/me")),
            Err(Refusal::Protected(_))
        ));
        assert!(matches!(
            g.check(&t.0.join("home")),
            Err(Refusal::ContainsProtected(_))
        ));
        assert!(matches!(
            g.check(&t.0.join("mnt/disk")),
            Err(Refusal::Protected(_))
        ));
        assert!(refused(&g, t.0.join("mnt")));
        assert!(refused(&g, &t.0), "temp dir contains the fake home");
        // Every ancestor of the fake home contains it, wherever $TMPDIR is.
        for dir in t.0.ancestors() {
            assert!(refused(&g, dir), "{} contains the fake home", dir.display());
        }
    }

    #[test]
    fn normal_files_inside_home_and_mounts_are_allowed() {
        let t = TempDir::new();
        let g = guard(&t);
        let docs = t.0.join("home/me/docs");
        assert_eq!(g.check(&docs).unwrap(), docs);
        let stuff = t.0.join("mnt/disk/stuff");
        assert_eq!(g.check(&stuff).unwrap(), stuff);
        // Trailing slash and `.` refer to the same entry.
        assert_eq!(g.check(&t.0.join("home/me/docs/")).unwrap(), docs);
        assert_eq!(g.check(&t.0.join("home/me/docs/.")).unwrap(), docs);
    }

    #[test]
    fn symlinks_cannot_bypass_the_list() {
        let t = TempDir::new();
        let g = guard(&t);
        let dir = t.0.join("home/me/docs");
        symlink("/etc", dir.join("etc-link")).unwrap();
        symlink(t.0.join("home/me"), dir.join("home-link")).unwrap();
        // The link itself may go (only the link is removed)...
        assert_eq!(
            g.check(&dir.join("etc-link")).unwrap(),
            dir.join("etc-link")
        );
        // ...but nothing reached through it.
        assert!(refused(&g, dir.join("etc-link/passwd")));
        assert!(refused(&g, dir.join("home-link/..")));
        assert!(refused(&g, dir.join("home-link/../..")));
        assert_eq!(
            g.check(&dir.join("home-link/docs")).unwrap(),
            dir,
            "resolved through the link to the real path"
        );
        assert_eq!(
            g.check(&dir.join("etc-link/")).unwrap(),
            dir.join("etc-link"),
            "trailing slash still means the link itself"
        );
    }

    #[test]
    fn dot_dot_cannot_bypass_the_list() {
        let t = TempDir::new();
        let g = guard(&t);
        let docs = t.0.join("home/me/docs");
        let up = "../".repeat(t.0.components().count() + 3);
        assert!(refused(&g, docs.join(format!("{up}etc"))));
        assert!(refused(&g, docs.join(format!("{up}usr/bin/ls"))));
        assert!(matches!(g.check(&docs.join("..")), Err(Refusal::NoName)));
        assert!(refused(&g, docs.join("../..")));
        // `docs/../docs` is just docs.
        assert_eq!(g.check(&docs.join("../docs")).unwrap(), docs);
    }

    #[test]
    fn relative_and_unresolvable_paths_are_refused() {
        let t = TempDir::new();
        let g = guard(&t);
        assert!(matches!(
            g.check(Path::new("docs")),
            Err(Refusal::NotAbsolute)
        ));
        assert!(matches!(
            g.check(&t.0.join("missing/dir/file")),
            Err(Refusal::Unresolvable(_))
        ));
        assert!(matches!(g.check(Path::new("/")), Err(Refusal::NoName)));
    }

    #[test]
    fn real_system_guard_protects_this_home() {
        let g = Guard::from_system().expect("mountinfo and HOME available");
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert!(refused(&g, &home));
        assert!(refused(&g, home.parent().unwrap()));
        assert!(refused(&g, "/"));
        assert!(refused(&g, "/proc"));
        for m in mounts::read_mounts().unwrap() {
            assert!(refused(&g, &m.mount_point), "{}", m.mount_point.display());
        }
    }

    #[test]
    fn extra_trees_and_points_are_protected() {
        let t = TempDir::new();
        let mut g = guard(&t);
        fs::create_dir_all(t.0.join("home/me/.local/state/cakefs")).unwrap();
        fs::create_dir_all(t.0.join("users/other/docs")).unwrap();
        g.protect_tree(&t.0.join("home/me/.local/state/cakefs"));
        g.protect_point(&t.0.join("users/other"));
        let state = t.0.join("home/me/.local/state");
        assert!(refused(&g, state.join("cakefs/log")));
        assert!(refused(&g, state.join("cakefs")));
        assert!(refused(&g, &state), "contains the log directory");
        assert!(refused(&g, t.0.join("users/other")));
        assert!(refused(&g, t.0.join("users")));
        assert!(!refused(&g, t.0.join("users/other/docs")));
    }

    #[test]
    fn real_guard_protects_log_and_all_homes() {
        let g = Guard::from_system().expect("mountinfo and HOME available");
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local/state"));
        assert!(refused(&g, state.join("cakefs")));
        assert!(refused(&g, state.join("cakefs/log")));
        for entry in fs::read_dir("/home").unwrap().flatten() {
            assert!(refused(&g, entry.path()), "{}", entry.path().display());
        }
    }

    #[test]
    fn destinations() {
        let t = TempDir::new();
        let g = guard(&t);
        assert_eq!(
            g.check_destination(&t.0.join("home/me")).unwrap(),
            t.0.join("home/me")
        );
        assert_eq!(
            g.check_destination(&t.0.join("mnt/disk")).unwrap(),
            t.0.join("mnt/disk")
        );
        for bad in ["/usr", "/etc/x", "/var/tmp", "relative"] {
            assert!(g.check_destination(Path::new(bad)).is_err(), "{bad}");
        }
        assert!(g.check_destination(&t.0.join("missing")).is_err());
        fs::write(t.0.join("file"), b"").unwrap();
        assert!(g.check_destination(&t.0.join("file")).is_err());
        assert!(resolve(Path::new("/etc/passwd")).is_ok());
        assert!(resolve(Path::new("rel")).is_err());
    }

    #[test]
    fn refusals_explain_themselves() {
        let g = Guard::new(Path::new("/nonexistent-home"), vec![]);
        let msg = g.check(Path::new("/etc/fstab")).unwrap_err().to_string();
        assert!(msg.contains("/etc"), "{msg}");
    }
}
