//! Undo of the last trash, rename or move from the Files view, for this
//! session only (kept in memory, one step, no redo).
//!
//! An undo is an ordinary engine job: a `Restore` out of the trash, or a
//! `Move` back (a rename is a move within its folder). So it goes through
//! the same guard, log, no-overwrite rules, progress and dry run as any
//! action. Each item carries the (device, inode) it had right after the
//! action; the engine refuses an item that is not that one any more.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::core::delete::{Report, Target, identity};
use crate::core::log::Action;

#[derive(Clone, Debug)]
pub struct Undo {
    /// `Restore` (undo of trash) or `Move` (undo of move and rename).
    pub action: Action,
    pub targets: Vec<Target>,
}

impl Undo {
    /// The undo of a finished trash or move job, from its done items;
    /// `None` for other actions or when nothing was done.
    pub fn of_job(action: Action, done: &[&Report]) -> Option<Undo> {
        let action = match action {
            Action::Trash => Action::Restore,
            Action::Move => Action::Move,
            _ => return None,
        };
        let targets: Vec<Target> = done
            .iter()
            .filter_map(|r| back(r.to.as_deref()?, &r.path, r.ident))
            .collect();
        (!targets.is_empty()).then_some(Undo { action, targets })
    }

    /// The undo of renaming `old` to `new` in `dir`.
    pub fn of_rename(dir: &Path, old: &[u8], new: &str) -> Option<Undo> {
        let now = dir.join(new);
        let ident = identity(&now);
        let target = back(&now, &dir.join(OsStr::from_bytes(old)), ident)?;
        Some(Undo {
            action: Action::Move,
            targets: vec![target],
        })
    }
}

/// Move what is now at `now` back to `was` (same name as before).
fn back(now: &Path, was: &Path, ident: Option<(u64, u64)>) -> Option<Target> {
    Some(Target {
        path: now.to_path_buf(),
        size: 0,
        entries: 0,
        name: Some(was.file_name()?.to_os_string()),
        to_dir: Some(was.parent()?.to_path_buf()),
        ident,
        stamp: None,
        keep: Vec::new(),
    })
}
