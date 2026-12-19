//! Clean-up suggestions (`x`): typical space hogs with their size.
//!
//! Only reads sizes (and pacman's own list of installed packages, to find
//! orphans and kernel modules no package owns). Folders in the home
//! directory are cleaned up through the normal `d` confirmation; for
//! system things only a command is shown (and `y` copies it). The program
//! never runs any of these commands.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::thread::{self, JoinHandle};

use crate::storage::browser::Browser;
use crate::storage::scan::{self, Options, Progress};
use crate::storage::tree::{Kind, NO_PARENT, ROOT, Tree, flag};

/// Per kind, at most this many `node_modules` / `target` folders (and
/// folders in `~/.cache`).
const TOP: usize = 5;

/// pacman's list of installed packages.
const PACMAN_DB: &str = "/var/lib/pacman/local";
/// Kernel modules, one folder per kernel version.
const MODULES: &str = "/usr/lib/modules";

/// Programs found in PATH that change a suggestion.
#[derive(Clone, Copy, Debug, Default)]
struct Tools {
    paccache: bool,
    gio: bool,
}

/// What the background thread found: sizes of items (by index), and more
/// items (folders in `~/.cache`, orphan packages, old kernel modules).
#[derive(Default)]
struct Found {
    sizes: Vec<(usize, Size)>,
    more: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Size {
    Measuring,
    /// Bytes; `true` = some parts could not be read (at least this much).
    Known(u64, bool),
    NoAccess,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fix {
    /// In the home directory: go there and use `d` (trash, with confirmation).
    Trash,
    /// System or tool managed: show this command, never run it.
    Command(String),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub label: &'static str,
    pub path: PathBuf,
    pub size: Size,
    pub fix: Fix,
}

pub struct Suggest {
    pub items: Vec<Item>,
    pub selected: usize,
    /// Feedback shown in the dialog (e.g. "copied").
    pub note: Option<String>,
    pending: Option<JoinHandle<Found>>,
}

impl Suggest {
    /// Collect the suggestions. Sizes of folders outside the scanned tree
    /// are measured in the background; call [`Suggest::poll`] on ticks.
    pub fn open(browser: Option<&Browser>, opts: Options) -> Self {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from);
        let tools = Tools {
            paccache: on_path("paccache"),
            gio: on_path("gio"),
        };
        let mut items = fixed_items(home.as_deref(), tools);
        let cache = home.as_deref().map(|h| h.join(".cache"));
        let tree = browser.map(|b| b.job.lock());
        let mut todo = Vec::new();
        let mut more = Vec::new();
        for (i, item) in items.iter_mut().enumerate() {
            match tree
                .as_ref()
                .and_then(|t| find(t, &item.path).map(|n| (t, n)))
            {
                Some((t, n)) => {
                    item.size = Size::Known(tree_size(t, n), false);
                    if cache.as_ref() == Some(&item.path) {
                        more.extend(cache_folders(t, n, &item.path));
                    }
                }
                None => todo.push((i, item.path.clone())),
            }
        }
        items.extend(more);
        if let Some(t) = &tree {
            items.extend(tree_items(t));
        }
        drop(tree);
        let opts = Options {
            one_file_system: true,
            ..opts
        };
        let pending = Some(thread::spawn(move || {
            let mut found = Found::default();
            for (i, path) in todo {
                let (size, tree) = measure_tree(&path, &opts);
                if let Some(t) = tree.filter(|_| cache.as_ref() == Some(&path)) {
                    found.more.extend(cache_folders(&t, ROOT, &path));
                }
                found.sizes.push((i, size));
            }
            found.more.extend(system_items(
                Path::new(PACMAN_DB),
                Path::new(MODULES),
                &opts,
            ));
            found
        }));
        let mut s = Suggest {
            items,
            selected: 0,
            note: None,
            pending,
        };
        s.sort();
        s
    }

    /// True while sizes are being measured.
    pub fn measuring(&self) -> bool {
        self.pending.is_some()
    }

    /// Take finished measurements. Returns true if something changed.
    pub fn poll(&mut self) -> bool {
        if !self.pending.as_ref().is_some_and(JoinHandle::is_finished) {
            return false;
        }
        if let Some(Ok(found)) = self.pending.take().map(JoinHandle::join) {
            for (i, size) in found.sizes {
                self.items[i].size = size;
            }
            self.items.extend(found.more);
        }
        // Items without anything to clean are left out.
        self.items.retain(|it| it.size != Size::Known(0, false));
        self.sort();
        true
    }

    fn sort(&mut self) {
        if self.pending.is_some() {
            return; // indices of `pending` refer to the current order
        }
        let keep = self.items.get(self.selected).map(|it| it.path.clone());
        self.items.sort_by_key(|it| match it.size {
            Size::Known(b, _) => (0, u64::MAX - b),
            Size::Measuring => (1, 0),
            Size::NoAccess => (2, 0),
        });
        self.selected = keep
            .and_then(|p| self.items.iter().position(|it| it.path == p))
            .unwrap_or(0);
    }

    pub fn selected_item(&self) -> Option<&Item> {
        self.items.get(self.selected)
    }

    pub fn move_by(&mut self, delta: isize) {
        let last = self.items.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
    }
}

/// The well-known places, if they exist (symlinks are never followed).
fn fixed_items(home: Option<&Path>, tools: Tools) -> Vec<Item> {
    // (label, base, path below base, fix)
    let mut list: Vec<(&'static str, &Path, &str, Fix)> = Vec::new();
    if let Some(h) = home {
        list.push(("Cache (home)", h, ".cache", Fix::Trash));
    }
    let pacman = if tools.paccache {
        "sudo paccache -r"
    } else {
        "sudo pacman -Sc"
    };
    let root = Path::new("/");
    list.push((
        "Pacman package cache",
        root,
        "var/cache/pacman/pkg",
        Fix::Command(pacman.to_owned()),
    ));
    list.push((
        "System journal",
        root,
        "var/log/journal",
        Fix::Command("sudo journalctl --vacuum-size=200M".to_owned()),
    ));
    if let Some(h) = home {
        list.push((
            "Podman",
            h,
            ".local/share/containers",
            Fix::Command("podman system prune".to_owned()),
        ));
    }
    list.push((
        "Docker",
        root,
        "var/lib/docker",
        Fix::Command("docker system prune".to_owned()),
    ));
    let command = |c: &str| Fix::Command(c.to_owned());
    if let Some(h) = home {
        list.push(("yay cache", h, ".cache/yay", command("yay -Sc")));
        list.push(("paru cache", h, ".cache/paru", command("paru -Sc")));
        list.push((
            "Flatpak (user)",
            h,
            ".local/share/flatpak",
            command("flatpak uninstall --user --unused"),
        ));
        if tools.gio {
            list.push((
                "Trash",
                h,
                ".local/share/Trash",
                command("gio trash --empty"),
            ));
        }
    }
    list.push((
        "Flatpak (system)",
        root,
        "var/lib/flatpak",
        command("flatpak uninstall --unused"),
    ));
    list.push((
        "Crash dumps",
        root,
        "var/lib/systemd/coredump",
        command("sudo systemd-tmpfiles --clean"),
    ));
    list.into_iter()
        .filter_map(|(label, base, rel, fix)| {
            // Only real folders: no symlink anywhere below `base`.
            let path = std::fs::canonicalize(base).ok()?.join(rel);
            let real = std::fs::canonicalize(&path).ok()?;
            (real == path && real.is_dir()).then_some(Item {
                label,
                path,
                size: Size::Measuring,
                fix,
            })
        })
        .collect()
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(program).is_file()))
}

fn measure(path: &Path, opts: &Options) -> Size {
    measure_tree(path, opts).0
}

/// The size of `path` and its tree (`None`: no access).
fn measure_tree(path: &Path, opts: &Options) -> (Size, Option<Tree>) {
    let Ok(root) = scan::open_root(path, opts) else {
        return (Size::NoAccess, None);
    };
    let progress = Progress::default();
    let tree = scan::scan(root, opts, &progress);
    let size = Size::Known(tree.node(ROOT).size, progress.errors.load(Relaxed) > 0);
    (size, Some(tree))
}

/// The biggest folders right in `~/.cache` (node `dir` of `tree`, at
/// `path`); the caches of yay and paru have their own suggestion.
fn cache_folders(tree: &Tree, dir: u32, path: &Path) -> Vec<Item> {
    let mut list: Vec<(u64, u32)> = tree
        .children(dir)
        .filter(|&c| {
            let n = tree.node(c);
            n.kind == Kind::Dir
                && n.flags & (flag::DELETED | flag::OTHER_FS) == 0
                && n.size > 0
                && !matches!(tree.name(c), b"yay" | b"paru")
        })
        .map(|c| (tree.node(c).size, c))
        .collect();
    list.sort_unstable_by(|a, b| b.cmp(a));
    list.into_iter()
        .take(TOP)
        .map(|(size, c)| Item {
            label: "Cache folder",
            path: path.join(OsStr::from_bytes(tree.name(c))),
            size: Size::Known(size, false),
            fix: Fix::Trash,
        })
        .collect()
}

/// Orphan packages and kernel modules no package owns, from pacman's list
/// of installed packages `db` and the modules folder `modules`.
fn system_items(db: &Path, modules: &Path, opts: &Options) -> Vec<Item> {
    let mut out = Vec::new();
    if let Some(list) = orphans(db).filter(|o| !o.is_empty()) {
        out.push(Item {
            label: "Orphan packages",
            path: db.to_owned(),
            size: Size::Known(list.iter().map(|o| o.1).sum(), false),
            fix: Fix::Command("sudo pacman -Rns $(pacman -Qtdq)".to_owned()),
        });
    }
    for dir in old_modules(modules, db) {
        out.push(Item {
            label: "Old kernel modules",
            size: measure(&dir, opts),
            fix: Fix::Command(format!("sudo rm -r {}", dir.display())),
            path: dir,
        });
    }
    out
}

/// One package in pacman's list (its `desc` file).
#[derive(Debug, Default, PartialEq, Eq)]
struct Package {
    name: String,
    /// Installed as a dependency (`%REASON%` 1), not on its own.
    dependency: bool,
    size: u64,
    /// `%DEPENDS%` and `%OPTDEPENDS%`, as written.
    needs: Vec<String>,
    provides: Vec<String>,
}

impl Package {
    fn parse(desc: &str) -> Package {
        let mut p = Package::default();
        let mut section = "";
        for line in desc.lines() {
            if line.starts_with('%') && line.ends_with('%') {
                section = line;
                continue;
            }
            if line.is_empty() {
                continue;
            }
            match section {
                "%NAME%" => p.name = line.to_owned(),
                "%REASON%" => p.dependency = line == "1",
                "%SIZE%" => p.size = line.parse().unwrap_or(0),
                "%DEPENDS%" | "%OPTDEPENDS%" => p.needs.push(line.to_owned()),
                "%PROVIDES%" => p.provides.push(line.to_owned()),
                _ => {}
            }
        }
        p
    }
}

/// `name` of `name>=1.2`, `name=1-1`, `name: what it adds`.
fn dep_name(dep: &str) -> &str {
    let dep = dep.split(':').next().unwrap_or(dep);
    dep.split(['<', '>', '=']).next().unwrap_or(dep).trim()
}

/// What `pacman -Qtdq` lists: packages installed as a dependency that no
/// installed package needs (also not optionally), with their sizes.
/// `None`: the list cannot be read.
fn orphans(db: &Path) -> Option<Vec<(String, u64)>> {
    let mut packages = Vec::new();
    for entry in std::fs::read_dir(db).ok()?.flatten() {
        if let Ok(desc) = std::fs::read_to_string(entry.path().join("desc")) {
            packages.push(Package::parse(&desc));
        }
    }
    let needed: HashSet<&str> = packages
        .iter()
        .flat_map(|p| p.needs.iter().map(|d| dep_name(d)))
        .collect();
    let mut list: Vec<(String, u64)> = packages
        .iter()
        .filter(|p| {
            p.dependency
                && !needed.contains(p.name.as_str())
                && !p.provides.iter().any(|v| needed.contains(dep_name(v)))
        })
        .map(|p| (p.name.clone(), p.size))
        .collect();
    list.sort();
    Some(list)
}

/// Folders in `modules` of a kernel that is no longer installed: no
/// `vmlinuz` in it and no package in `db` owns it. Hidden folders and
/// names with other characters than letters, digits and `._+-` are left
/// alone (the command shown must be safe to paste).
fn old_modules(modules: &Path, db: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(modules) else {
        return Vec::new();
    };
    let candidates: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let safe = !name.starts_with('.')
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b));
            let kernel = e.path().join("vmlinuz").symlink_metadata().is_ok();
            (safe && !kernel).then(|| (name, e.path()))
        })
        .collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    // The file lists of all packages: a folder in one of them is owned.
    let Ok(entries) = std::fs::read_dir(db) else {
        return Vec::new();
    };
    let mut owned = HashSet::new();
    for entry in entries.flatten() {
        let Ok(list) = std::fs::read_to_string(entry.path().join("files")) else {
            continue;
        };
        for (name, _) in &candidates {
            if list.contains(&format!("\nusr/lib/modules/{name}/")) {
                owned.insert(name.clone());
            }
        }
    }
    candidates
        .into_iter()
        .filter(|(name, _)| !owned.contains(name))
        .map(|(_, path)| path)
        .collect()
}

/// Node of `path` in the scanned tree, if it was scanned (not skipped as
/// another disk and not deleted).
pub fn find(tree: &Tree, path: &Path) -> Option<u32> {
    let root = Path::new(OsStr::from_bytes(tree.name(ROOT)));
    let rel = path.strip_prefix(root).ok()?;
    let mut n = ROOT;
    for c in rel.components() {
        let Component::Normal(name) = c else {
            return None;
        };
        n = tree.children(n).find(|&k| {
            tree.name(k) == name.as_bytes() && tree.node(k).flags & flag::DELETED == 0
        })?;
    }
    (tree.node(n).flags & flag::OTHER_FS == 0).then_some(n)
}

fn tree_size(tree: &Tree, n: u32) -> u64 {
    tree.node(n).size
}

/// The biggest `node_modules` (outermost only) and Rust `target` folders
/// (next to a `Cargo.toml`) in the scanned tree.
fn tree_items(tree: &Tree) -> Vec<Item> {
    let mut modules = Vec::new();
    let mut targets = Vec::new();
    for i in 1..tree.len() {
        let n = *tree.node(i);
        if n.kind != Kind::Dir || n.flags & (flag::DELETED | flag::OTHER_FS) != 0 || n.size == 0 {
            continue;
        }
        let list = match tree.name(i) {
            b"node_modules" => &mut modules,
            b"target" if has_child(tree, n.parent, b"Cargo.toml") => &mut targets,
            _ => continue,
        };
        if visible_outermost(tree, i) {
            list.push((n.size, i));
        }
    }
    let mut out = Vec::new();
    for (label, mut list) in [("node_modules", modules), ("Rust build (target)", targets)] {
        list.sort_unstable_by(|a, b| b.cmp(a));
        out.extend(list.into_iter().take(TOP).map(|(size, i)| Item {
            label,
            path: PathBuf::from(OsStr::from_bytes(&tree.path(i))),
            size: Size::Known(size, false),
            fix: Fix::Trash,
        }));
    }
    out
}

fn has_child(tree: &Tree, dir: u32, name: &[u8]) -> bool {
    dir != NO_PARENT && tree.children(dir).any(|k| tree.name(k) == name)
}

/// No ancestor is deleted or itself a `node_modules`.
fn visible_outermost(tree: &Tree, i: u32) -> bool {
    let mut a = tree.node(i).parent;
    while a != NO_PARENT {
        if tree.node(a).flags & flag::DELETED != 0 || tree.name(a) == b"node_modules" {
            return false;
        }
        a = tree.node(a).parent;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::browser::ScanJob;
    use crate::testdir::TestDir;
    use std::time::{Duration, Instant};

    fn scanned(t: &TestDir) -> Browser {
        let root = scan::open_root(&t.path(""), &Options::default()).unwrap();
        let tree = scan::scan(root, &Options::default(), &Progress::default());
        Browser::new(ScanJob::finished(tree))
    }

    #[test]
    fn finds_node_modules_and_rust_targets_in_the_tree() {
        let t = TestDir::new();
        t.write("web/node_modules/a/index.js", &[1; 9000]);
        t.write("web/node_modules/a/node_modules/b.js", &[1; 9000]); // nested: not separate
        t.write("small/node_modules/x.js", &[1; 10]);
        t.write("rs/Cargo.toml", b"[package]");
        t.write("rs/target/debug/app", &[1; 50000]);
        t.write("other/target/file", &[1; 50000]); // no Cargo.toml: not a build dir
        let b = scanned(&t);
        let items = tree_items(&b.job.lock());
        let names: Vec<_> = items
            .iter()
            .map(|i| i.path.strip_prefix(t.path("")).unwrap().to_owned())
            .collect();
        assert_eq!(
            names,
            [
                PathBuf::from("web/node_modules"),
                "small/node_modules".into(),
                "rs/target".into()
            ]
        );
        assert!(items.iter().all(|i| i.fix == Fix::Trash));
        assert!(matches!(items[0].size, Size::Known(s, false) if s >= 18000));
    }

    #[test]
    fn deleted_folders_are_not_suggested() {
        let t = TestDir::new();
        t.write("p/node_modules/a.js", &[1; 9000]);
        let mut b = scanned(&t);
        let n = find(&b.job.lock(), &t.path("p")).unwrap();
        b.remove_nodes(&[n]);
        assert!(tree_items(&b.job.lock()).is_empty());
        assert_eq!(find(&b.job.lock(), &t.path("p/node_modules")), None);
    }

    #[test]
    fn find_walks_the_tree() {
        let t = TestDir::new();
        t.write("a/b/c.txt", b"x");
        let b = scanned(&t);
        let tree = b.job.lock();
        let n = find(&tree, &t.path("a/b/c.txt")).unwrap();
        assert_eq!(tree.path(n), t.path("a/b/c.txt").as_os_str().as_bytes());
        assert_eq!(find(&tree, &t.path("")), Some(ROOT));
        assert_eq!(find(&tree, &t.path("a/missing")), None);
        assert_eq!(find(&tree, Path::new("/elsewhere")), None);
    }

    #[test]
    fn fixed_places_only_when_present_and_commands_only_for_system() {
        let t = TestDir::new();
        t.write(".cache/app/blob", &[1; 5000]);
        std::os::unix::fs::symlink("/usr", t.path(".local")).unwrap(); // never followed
        t.write(".cache/yay/pkg.tar", &[1; 100]);
        let tools = Tools {
            paccache: true,
            gio: true,
        };
        let items = fixed_items(Some(&t.path("")), tools);
        let cache = items.iter().find(|i| i.label.starts_with("Cache")).unwrap();
        assert_eq!(cache.fix, Fix::Trash);
        assert!(!items.iter().any(|i| i.label == "Podman"));
        let yay = items.iter().find(|i| i.label == "yay cache").unwrap();
        assert_eq!(yay.fix, Fix::Command("yay -Sc".to_owned()));
        assert!(!items.iter().any(|i| i.label == "paru cache"), "no folder");
        for it in items.iter().filter(|i| i.path.starts_with("/var")) {
            assert!(matches!(it.fix, Fix::Command(_)), "{}", it.label);
        }
        // The trash: only with gio (the Files view empties it too).
        let home = TestDir::new();
        home.write(".local/share/Trash/files/a", &[1; 100]);
        let with = fixed_items(Some(&home.path("")), tools);
        let trash = with.iter().find(|i| i.label == "Trash").unwrap();
        assert_eq!(trash.fix, Fix::Command("gio trash --empty".to_owned()));
        let no_gio = fixed_items(Some(&home.path("")), Tools::default());
        assert!(!no_gio.iter().any(|i| i.label == "Trash"));
        let pacman = fixed_items(None, Tools::default())
            .into_iter()
            .find(|i| i.label.starts_with("Pacman"));
        if let Some(p) = pacman {
            assert_eq!(p.fix, Fix::Command("sudo pacman -Sc".to_owned()));
        }
    }

    #[test]
    fn sizes_are_measured_in_the_background_and_sorted() {
        let t = TestDir::new();
        t.write("big/f", &[1; 100_000]);
        t.write("small/f", &[1; 10]);
        t.write("empty/.keep", b"");
        let locked = t.path("locked");
        std::fs::create_dir(&locked).unwrap();
        let mk = |p: PathBuf| Item {
            label: "x",
            path: p,
            size: Size::Measuring,
            fix: Fix::Trash,
        };
        let todo: Vec<(usize, PathBuf)> = ["small", "big", "locked"]
            .iter()
            .enumerate()
            .map(|(i, n)| (i, t.path(n)))
            .collect();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let opts = Options::default();
        let mut s = Suggest {
            items: todo.iter().map(|(_, p)| mk(p.clone())).collect(),
            selected: 0,
            note: None,
            pending: Some(thread::spawn(move || Found {
                sizes: todo
                    .into_iter()
                    .map(|(i, p)| (i, measure(&p, &opts)))
                    .collect(),
                more: Vec::new(),
            })),
        };
        let end = Instant::now() + Duration::from_secs(10);
        while !s.poll() {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(5));
        }
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        let order: Vec<_> = s
            .items
            .iter()
            .map(|i| i.path.file_name().unwrap().to_owned())
            .collect();
        assert_eq!(order, ["big", "small", "locked"]);
        assert!(matches!(s.items[0].size, Size::Known(b, false) if b >= 100_000));
        if !rustix::process::geteuid().is_root() {
            assert_eq!(s.items[2].size, Size::NoAccess);
        }
        assert!(!s.measuring());
    }

    /// A package in a fake pacman list.
    fn package(t: &TestDir, name: &str, desc: &str, files: &str) {
        t.write(
            &format!("db/{name}-1-1/desc"),
            format!("%NAME%\n{name}\n\n{desc}").as_bytes(),
        );
        t.write(
            &format!("db/{name}-1-1/files"),
            format!("%FILES%\n{files}").as_bytes(),
        );
    }

    #[test]
    fn orphans_are_dependencies_nothing_needs() {
        let t = TestDir::new();
        // app (explicit) needs lib>=2 and optionally docs; lib needs base.
        package(
            &t,
            "app",
            "%SIZE%\n10\n\n%DEPENDS%\nlib>=2\n\n%OPTDEPENDS%\ndocs: manuals\n",
            "",
        );
        package(
            &t,
            "lib",
            "%SIZE%\n20\n\n%REASON%\n1\n\n%DEPENDS%\nbase\n",
            "",
        );
        package(&t, "base", "%SIZE%\n30\n\n%REASON%\n1\n", "");
        package(&t, "docs", "%SIZE%\n40\n\n%REASON%\n1\n", "");
        // Needed only through what it provides.
        package(
            &t,
            "libfoo",
            "%SIZE%\n50\n\n%REASON%\n1\n\n%PROVIDES%\nfoo.so=1-64\n",
            "",
        );
        package(&t, "user", "%DEPENDS%\nfoo.so=1-64\n", "");
        // Left over: two orphans (one needs the other: only the top one
        // counts, as with pacman -Qtdq).
        package(
            &t,
            "old",
            "%SIZE%\n1000\n\n%REASON%\n1\n\n%DEPENDS%\nolder\n",
            "",
        );
        package(&t, "older", "%SIZE%\n2000\n\n%REASON%\n1\n", "");
        package(&t, "solo", "%SIZE%\n300\n\n%REASON%\n1\n", "");
        assert_eq!(
            orphans(&t.path("db")).unwrap(),
            [("old".to_owned(), 1000), ("solo".to_owned(), 300)]
        );
        assert_eq!(orphans(&t.path("nothing")), None);
        assert_eq!(dep_name("python-foo>=1.2: what for"), "python-foo");
        let items = system_items(&t.path("db"), &t.path("none"), &Options::default());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].size, Size::Known(1300, false));
        assert_eq!(
            items[0].fix,
            Fix::Command("sudo pacman -Rns $(pacman -Qtdq)".to_owned())
        );
    }

    #[test]
    fn kernel_modules_without_a_kernel_or_a_package_are_old() {
        let t = TestDir::new();
        t.write("modules/6.1.1-arch1-1/vmlinuz", b"k");
        t.write("modules/6.0.9-arch1-1/kernel/a.ko", &[1; 5000]);
        t.write("modules/6.0.9-arch1-1/extramodules/b.ko", &[1; 3000]);
        t.write("modules/6.2.0-dkms/updates/c.ko", b"x");
        t.write("modules/.old/x", b"x");
        t.write("modules/bad name;rm/x", b"x");
        package(
            &t,
            "dkms-thing",
            "",
            "usr/lib/modules/6.2.0-dkms/\nusr/lib/modules/6.2.0-dkms/updates/c.ko\n",
        );
        let old = old_modules(&t.path("modules"), &t.path("db"));
        assert_eq!(old, [t.path("modules/6.0.9-arch1-1")]);
        let items = system_items(&t.path("db"), &t.path("modules"), &Options::default());
        let it = items
            .iter()
            .find(|i| i.label == "Old kernel modules")
            .unwrap();
        assert!(matches!(it.size, Size::Known(b, false) if b >= 8000));
        assert_eq!(
            it.fix,
            Fix::Command(format!(
                "sudo rm -r {}",
                t.path("modules/6.0.9-arch1-1").display()
            ))
        );
    }

    #[test]
    fn the_biggest_folders_in_the_cache_come_from_the_scan() {
        let t = TestDir::new();
        for (name, size) in [
            ("a", 20_000),
            ("b", 60_000),
            ("c", 40_000),
            ("yay", 200_000),
            ("d", 1),
            ("e", 5000),
            ("f", 9000),
        ] {
            t.write(&format!(".cache/{name}/blob"), &vec![1; size]);
        }
        t.write(".cache/loose-file", &[1; 50_000]);
        let b = scanned(&t);
        let tree = b.job.lock();
        let cache = find(&tree, &t.path(".cache")).unwrap();
        let items = cache_folders(&tree, cache, &t.path(".cache"));
        let names: Vec<_> = items
            .iter()
            .map(|i| i.path.file_name().unwrap().to_owned())
            .collect();
        assert_eq!(names.len(), TOP);
        assert_eq!(
            &names[..3],
            ["b", "c", "a"],
            "yay has its own line; files are not folders"
        );
        assert!(
            items
                .iter()
                .all(|i| i.fix == Fix::Trash && i.label == "Cache folder")
        );
    }
}
