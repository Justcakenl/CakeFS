//! Mounted file systems: `/proc/self/mountinfo` parsing and the disk list.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;

/// One line of `/proc/self/mountinfo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub id: u64,
    pub mount_point: PathBuf,
    pub fstype: String,
    pub source: String,
}

/// A disk (block device) for the overview screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disk {
    pub name: String,
    pub mount_point: PathBuf,
    pub fstype: String,
    pub total: u64,
    pub used: u64,
    /// Space available to unprivileged users.
    pub free: u64,
}

pub fn read_mounts() -> io::Result<Vec<Mount>> {
    Ok(parse_mountinfo(&std::fs::read_to_string(
        "/proc/self/mountinfo",
    )?))
}

/// Parse mountinfo text; malformed lines are skipped.
pub fn parse_mountinfo(text: &str) -> Vec<Mount> {
    text.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<Mount> {
    // 36 35 98:0 /root /mnt/point rw,noatime master:1 - ext4 /dev/sda1 rw
    let fields: Vec<&str> = line.split(' ').collect();
    let sep = fields.iter().position(|&f| f == "-")?;
    if sep < 6 || fields.len() < sep + 3 {
        return None;
    }
    Some(Mount {
        id: fields[0].parse().ok()?,
        mount_point: PathBuf::from(unescape(fields[4])),
        fstype: fields[sep + 1].to_owned(),
        source: unescape(fields[sep + 2]),
    })
}

/// Undo the kernel's octal escapes (`\040` = space, `\011` = tab, ...).
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 4 <= b.len() {
            let oct = &b[i + 1..i + 4];
            if oct.iter().all(|c| (b'0'..=b'7').contains(c)) {
                let v = oct.iter().fold(0u32, |v, &c| v * 8 + u32::from(c - b'0'));
                if let Ok(byte) = u8::try_from(v) {
                    out.push(byte);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Mounts that are real disks: the source is a block device. Every device is
/// listed once (btrfs subvolumes share it), with its shortest mount point.
pub fn disk_mounts(mounts: &[Mount]) -> Vec<&Mount> {
    let mut by_source: HashMap<&str, &Mount> = HashMap::new();
    for m in mounts {
        if !m.source.starts_with("/dev/") || m.fstype == "squashfs" {
            continue;
        }
        let shorter =
            |old: &&Mount| m.mount_point.as_os_str().len() < old.mount_point.as_os_str().len();
        match by_source.get(m.source.as_str()) {
            Some(old) if !shorter(old) => {}
            _ => {
                by_source.insert(&m.source, m);
            }
        }
    }
    let mut disks: Vec<&Mount> = by_source.into_values().collect();
    disks.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
    disks
}

/// The disk list with sizes from `statvfs`. Disks that cannot be queried
/// are left out.
pub fn disks(mounts: &[Mount]) -> Vec<Disk> {
    disk_mounts(mounts)
        .into_iter()
        .filter_map(|m| {
            let st = rustix::fs::statvfs(&m.mount_point).ok()?;
            let unit = st.f_frsize;
            let total = st.f_blocks * unit;
            if total == 0 {
                return None;
            }
            Some(Disk {
                name: m.source.rsplit('/').next().unwrap_or(&m.source).to_owned(),
                mount_point: m.mount_point.clone(),
                fstype: m.fstype.clone(),
                total,
                used: st.f_blocks.saturating_sub(st.f_bfree) * unit,
                free: st.f_bavail * unit,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Modeled on this machine's /proc/self/mountinfo (btrfs subvolumes,
    // pseudo file systems, an escaped space, a squashfs loop mount).
    const SAMPLE: &str = "\
22 1 0:21 /@ / rw,noatime shared:1 - btrfs /dev/mapper/root rw,compress=zstd:1,ssd,subvolid=256,subvol=/@
23 22 0:22 / /proc rw,nosuid,nodev,noexec,relatime shared:5 - proc proc rw
24 22 0:23 / /sys rw,nosuid,nodev,noexec,relatime shared:6 - sysfs sys rw
25 22 0:5 / /dev rw,nosuid shared:2 - devtmpfs dev rw,size=16007588k
40 22 0:21 /@home /home rw,noatime shared:40 - btrfs /dev/mapper/root rw,subvolid=257,subvol=/@home
41 22 0:21 /@log /var/log rw,noatime shared:41 - btrfs /dev/mapper/root rw,subvolid=258,subvol=/@log
42 22 259:1 / /boot rw,relatime shared:42 - vfat /dev/nvme0n1p1 rw,fmask=0077
43 22 8:1 / /mnt/data rw,relatime shared:43 - ext4 /dev/sda1 rw
44 22 8:17 / /mnt/my\\040games rw,relatime shared:44 - ext4 /dev/sdb1 rw
45 22 0:40 / /tmp rw,nosuid,nodev shared:45 - tmpfs tmpfs rw
46 22 7:0 / /snap/core/1 ro shared:46 - squashfs /dev/loop0 ro
bogus line
";

    #[test]
    fn parses_fields_and_escapes() {
        let m = parse_mountinfo(SAMPLE);
        assert_eq!(m.len(), 11);
        assert_eq!(m[0].id, 22);
        assert_eq!(m[0].mount_point, PathBuf::from("/"));
        assert_eq!(m[0].fstype, "btrfs");
        assert_eq!(m[0].source, "/dev/mapper/root");
        assert_eq!(m[8].mount_point, PathBuf::from("/mnt/my games"));
    }

    #[test]
    fn disks_skip_pseudo_fs_and_dedupe_subvolumes() {
        let m = parse_mountinfo(SAMPLE);
        let points: Vec<_> = disk_mounts(&m)
            .iter()
            .map(|d| d.mount_point.to_string_lossy().into_owned())
            .collect();
        assert_eq!(points, ["/", "/boot", "/mnt/data", "/mnt/my games"]);
    }

    #[test]
    fn unescape_handles_edge_cases() {
        assert_eq!(unescape("a\\040b"), "a b");
        assert_eq!(unescape("tab\\011"), "tab\t");
        assert_eq!(unescape("back\\134slash"), "back\\slash");
        assert_eq!(unescape("short\\04"), "short\\04");
        assert_eq!(unescape("\\"), "\\");
    }

    #[test]
    fn real_disks_have_sizes() {
        let mounts = read_mounts().expect("mountinfo readable");
        for d in disks(&mounts) {
            assert!(d.total > 0);
            assert!(d.used <= d.total);
            assert!(d.free <= d.total);
        }
    }
}
