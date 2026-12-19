//! The clipboard of Files: `C` copies, `M` cuts, `v` pastes into the
//! folder shown. Only in memory: never the system clipboard, never on
//! disk, gone on quit. It holds paths (as bytes) and how each item was
//! ([`Stamp`]), never content; `v` checks every item again, and the
//! engine once more right before it acts.

use std::collections::HashSet;
use std::path::PathBuf;

use crate::core::delete::Stamp;
use crate::core::log::Action;
use crate::ui::{count, group};

/// Most items on the clipboard.
pub const LIMIT: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clip {
    /// [`Action::Copy`] (`C`) or [`Action::Move`] (`M`).
    pub action: Action,
    pub items: Vec<(PathBuf, Stamp)>,
}

/// `Err` with a line for the user when `n` items do not fit.
pub fn fits(n: usize) -> Result<(), String> {
    if n > LIMIT {
        return Err(format!(
            "At most {} items fit on the clipboard ({} chosen); nothing was put on it.",
            group(LIMIT as u64),
            group(n as u64)
        ));
    }
    Ok(())
}

impl Clip {
    /// Put `paths` on the clipboard as they are now, with a line for the
    /// status bar; `Err` = a line saying why nothing was put on it.
    pub fn take(action: Action, paths: Vec<PathBuf>) -> Result<(Clip, String), String> {
        if paths.is_empty() {
            return Err("Nothing to put on the clipboard.".to_owned());
        }
        fits(paths.len())?;
        let total = paths.len();
        let now = Stamp::now_all(paths.iter().map(PathBuf::as_path));
        let items: Vec<(PathBuf, Stamp)> = paths
            .into_iter()
            .zip(now)
            .filter_map(|(p, s)| Some((p, s?)))
            .collect();
        if items.is_empty() {
            return Err("Cannot be read; nothing was put on the clipboard.".to_owned());
        }
        let clip = Clip { action, items };
        let mut line = format!(
            "Clipboard: {} to {}",
            count(clip.items.len() as u64, "item", "items"),
            clip.verb()
        );
        if clip.items.len() < total {
            line.push_str(&format!(
                " ({} not readable)",
                group((total - clip.items.len()) as u64)
            ));
        }
        Ok((clip, line))
    }

    /// "copy" or "move".
    pub fn verb(&self) -> &'static str {
        if self.action == Action::Move {
            "move"
        } else {
            "copy"
        }
    }

    /// Items renamed within their folder (`old` -> `new`) stay on the
    /// clipboard under the new name (the same item: its stamp holds).
    pub fn follow(&mut self, renamed: &[(PathBuf, PathBuf)]) {
        if renamed.is_empty() {
            return;
        }
        let to: std::collections::HashMap<&PathBuf, &PathBuf> = renamed
            .iter()
            .filter(|(a, b)| a.parent() == b.parent())
            .map(|(a, b)| (a, b))
            .collect();
        for (p, _) in &mut self.items {
            if let Some(new) = to.get(p) {
                *p = (*new).clone();
            }
        }
    }

    /// Forget items that left their place (moved, trashed, deleted).
    /// False when nothing is left.
    pub fn forget(&mut self, gone: &[PathBuf]) -> bool {
        if !gone.is_empty() {
            let gone: HashSet<&PathBuf> = gone.iter().collect();
            self.items.retain(|(p, _)| !gone.contains(p));
        }
        !self.items.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    #[test]
    fn take_stamps_what_is_there_and_refuses_too_many() {
        let t = TestDir::new();
        t.write("a.txt", b"a");
        std::fs::create_dir(t.path("dir")).unwrap();
        let paths = vec![t.path("a.txt"), t.path("dir"), t.path("gone")];
        let (clip, line) = Clip::take(Action::Copy, paths).unwrap();
        assert_eq!(line, "Clipboard: 2 items to copy (1 not readable)");
        assert!(!clip.items[0].1.dir && clip.items[1].1.dir);
        assert_eq!(Some(clip.items[0].1), Stamp::now(&t.path("a.txt")));
        assert_eq!(Some(clip.items[1].1), Stamp::now(&t.path("dir")));
        let (one, line) = Clip::take(Action::Move, vec![t.path("a.txt")]).unwrap();
        assert_eq!(
            (one.verb(), line.as_str()),
            ("move", "Clipboard: 1 item to move")
        );
        let many = vec![t.path("a.txt"); LIMIT + 1];
        assert!(
            Clip::take(Action::Copy, many)
                .unwrap_err()
                .starts_with("At most 10,000 items")
        );
        assert!(Clip::take(Action::Copy, vec![t.path("gone")]).is_err());
        assert!(Clip::take(Action::Copy, Vec::new()).is_err());
        let mut clip = clip;
        assert!(clip.forget(&[t.path("a.txt")]));
        assert_eq!(clip.items.len(), 1);
        assert!(!clip.forget(&[t.path("dir")]));
    }
}
