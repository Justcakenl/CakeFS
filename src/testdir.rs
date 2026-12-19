//! Test-only sandbox for destructive tests.
//!
//! Every test that really deletes or moves works inside a `TestDir` (a fresh
//! directory under `$TMPDIR`) and passes each path through
//! [`TestDir::checked`], which panics if the path is outside the sandbox.
//! Nothing reads or changes `$HOME`/`XDG_*`: the code under test gets its
//! trash and log locations as explicit sandbox paths.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub struct TestDir {
    root: PathBuf,
}

impl TestDir {
    pub fn new() -> Self {
        Self::new_in(&std::env::temp_dir()).expect("create sandbox")
    }

    /// A sandbox under `base` (e.g. another file system); `None` if `base`
    /// is not writable.
    pub fn new_in(base: &Path) -> Option<Self> {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = base.join(format!(
            "cakefs-sandbox-{}-{}",
            std::process::id(),
            N.fetch_add(1, Relaxed)
        ));
        fs::create_dir(&dir).ok()?;
        Some(TestDir {
            root: fs::canonicalize(dir).expect("canonical sandbox"),
        })
    }

    /// Path inside the sandbox (`""` = the sandbox itself).
    pub fn path(&self, rel: &str) -> PathBuf {
        assert!(!Path::new(rel).is_absolute(), "relative paths only");
        self.root.join(rel)
    }

    /// Create a file (and its parents) inside the sandbox.
    pub fn write(&self, rel: &str, content: &[u8]) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    /// Panic unless `path` is strictly inside the sandbox; use before every
    /// destructive call in a test.
    pub fn checked<'a>(&self, path: &'a Path) -> &'a Path {
        assert!(
            path.is_absolute()
                && path.starts_with(&self.root)
                && path != self.root
                && !path.components().any(|c| c == Component::ParentDir),
            "refusing test path outside the sandbox: {}",
            path.display()
        );
        path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        // Tests may have removed permissions; restore them, then clean up.
        fn open_up(dir: &Path) {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    open_up(&entry.path());
                }
            }
        }
        open_up(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn checked_refuses_paths_outside() {
    let t = TestDir::new();
    let inside = t.path("a/b");
    assert_eq!(t.checked(&inside), inside);
    for bad in [
        PathBuf::from("/etc/passwd"),
        t.path(""),
        t.path("../x"),
        PathBuf::from("relative"),
    ] {
        let r = std::panic::catch_unwind(|| {
            t.checked(&bad);
        });
        assert!(r.is_err(), "{} must be refused", bad.display());
    }
}
