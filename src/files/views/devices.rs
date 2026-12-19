//! Devices: the disks (block devices, from `/proc/self/mountinfo`) with
//! their free space, via [`crate::core::mounts::disks`]. Read-only: no
//! mount or unmount. The sizes (`statvfs`) are read on a background
//! thread, so a slow disk never holds up the screen; they are read again
//! after an action finished.

use std::thread::JoinHandle;

use crate::core::mounts::{self, Disk};

#[derive(Default)]
pub struct Devices {
    pub list: Vec<Disk>,
    /// Why the mounts could not be read.
    pub error: Option<String>,
    job: Option<JoinHandle<Result<Vec<Disk>, String>>>,
}

impl Devices {
    /// Start reading the disks in the background. Tests never read the
    /// real ones.
    pub fn load() -> Devices {
        let mut d = Devices::default();
        if !cfg!(test) {
            d.refresh();
        }
        d
    }

    /// Read the disks again (unless a read is still running).
    pub fn refresh(&mut self) {
        if self.job.is_none() {
            self.job = Some(std::thread::spawn(|| {
                mounts::read_mounts()
                    .map(|m| mounts::disks(&m))
                    .map_err(|e| format!("cannot read the mounts: {e}"))
            }));
        }
    }

    pub fn loading(&self) -> bool {
        self.job.is_some()
    }

    /// Take a finished read. Returns true when the list changed.
    pub fn poll(&mut self) -> bool {
        if !self.job.as_ref().is_some_and(JoinHandle::is_finished) {
            return false;
        }
        match self.job.take().map(JoinHandle::join) {
            Some(Ok(Ok(list))) => (self.list, self.error) = (list, None),
            Some(Ok(Err(e))) => self.error = Some(e),
            _ => self.error = Some("cannot read the mounts".to_owned()),
        }
        true
    }
}

/// The name shown for a disk: the last part of where it is mounted (`/`
/// for the root).
pub fn name(d: &Disk) -> String {
    d.mount_point.file_name().map_or_else(
        || "/".to_owned(),
        |n| crate::ui::display_name(n.as_encoded_bytes()),
    )
}

/// The cursor of the devices list (`V`).
#[derive(Default)]
pub struct DevicesView {
    pub selected: usize,
    /// First shown row (kept by the drawing code).
    pub offset: usize,
    /// Rows per page (set by the drawing code).
    pub page: usize,
}

impl DevicesView {
    pub fn move_by(&mut self, len: usize, delta: isize) -> bool {
        let before = self.selected;
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(len.saturating_sub(1));
        self.selected != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(crate) fn disk(mount: &str, free: u64) -> Disk {
        Disk {
            name: "sda1".to_owned(),
            mount_point: PathBuf::from(mount),
            fstype: "ext4".to_owned(),
            total: 4 * free,
            used: 3 * free,
            free,
        }
    }

    #[test]
    fn names_and_the_background_read() {
        assert_eq!(name(&disk("/", 1)), "/");
        assert_eq!(name(&disk("/mnt/Data", 1)), "Data");
        assert_eq!(name(&disk("/run/media/me/USB\nStick", 1)), "USB?Stick");
        let mut d = Devices::load();
        assert!(
            !d.loading() && d.list.is_empty(),
            "tests never read the real disks"
        );
        d.refresh();
        let start = std::time::Instant::now();
        while !d.poll() {
            assert!(start.elapsed().as_secs() < 10);
        }
        assert!(d.error.is_none());
        let mut v = DevicesView::default();
        assert!(v.move_by(3, 9) && v.selected == 2 && !v.move_by(3, 1));
    }
}
