//! The icons of Files and Storage in three sets (`icons = nerd|unicode|ascii`).
//! Every icon is one character and a space: two cells. An icon is chosen
//! from the kind of entry and its name only (fixed lists, no file system
//! calls), so drawing a row costs nothing extra.
//!
//! The Nerd set uses the Material Design outline glyphs of Nerd Fonts 3
//! (`nf-md-*`). The Unicode set uses plain characters most fonts have; the
//! ASCII set is what the ASCII screen makes of the Unicode set.

use crate::core::mounts::Disk;
use crate::core::theme::Icons;
use crate::files::file_kind::FileKind;

/// A folder with a well-known name (in HOME, the sidebar and the lists).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Folder {
    Plain,
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    Videos,
    Projects,
    Games,
    Work,
    Public,
    Templates,
    Bin,
    Wallpapers,
    Config,
}

/// The views of the Files sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Recents,
    Trash,
    Pinned,
    Devices,
    Settings,
}

/// The sort of a disk, from its mount point and file system type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskSort {
    Internal,
    Removable,
    Network,
    Optical,
}

/// The folder sort of `name`: exact names, ASCII case ignored.
pub fn folder_of(name: &[u8]) -> Folder {
    const NAMES: &[(&[u8], Folder)] = &[
        (b"desktop", Folder::Desktop),
        (b"documents", Folder::Documents),
        (b"docs", Folder::Documents),
        (b"downloads", Folder::Downloads),
        (b"music", Folder::Music),
        (b"pictures", Folder::Pictures),
        (b"photos", Folder::Pictures),
        (b"images", Folder::Pictures),
        (b"videos", Folder::Videos),
        (b"movies", Folder::Videos),
        (b"projects", Folder::Projects),
        (b"code", Folder::Projects),
        (b"src", Folder::Projects),
        (b"dev", Folder::Projects),
        (b"repos", Folder::Projects),
        (b"games", Folder::Games),
        (b"work", Folder::Work),
        (b"public", Folder::Public),
        (b"templates", Folder::Templates),
        (b"bin", Folder::Bin),
        (b"wallpapers", Folder::Wallpapers),
        (b".config", Folder::Config),
    ];
    NAMES
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map_or(Folder::Plain, |&(_, f)| f)
}

/// A folder named `name` in a list (`open`: unfolded in the tree): always a
/// folder, with a hint of what it holds when its name is well known.
pub fn folder(name: &[u8], open: bool) -> &'static str {
    match Icons::current() {
        Icons::Nerd => match folder_of(name) {
            _ if open => "\u{f0dcf} ",
            Folder::Documents => "\u{f0c83} ",
            Folder::Downloads => "\u{f10e9} ",
            Folder::Music => "\u{f135a} ",
            Folder::Pictures | Folder::Wallpapers => "\u{f024f} ",
            Folder::Videos => "\u{f19fb} ",
            Folder::Public => "\u{f0b9c} ",
            Folder::Config => "\u{f107e} ",
            _ => "\u{f0256} ",
        },
        Icons::Unicode => "■ ",
        Icons::Ascii => "# ",
    }
}

/// A folder named `name` in the sidebar and the title: what it holds when
/// its name is well known (as file managers show their places).
pub fn place(name: &[u8]) -> &'static str {
    let sort = folder_of(name);
    match Icons::current() {
        Icons::Nerd => match sort {
            Folder::Plain => "\u{f0256} ",
            Folder::Desktop => "\u{f0379} ",
            Folder::Documents => "\u{f09ee} ",
            Folder::Downloads => "\u{f0120} ",
            Folder::Music => "\u{f0387} ",
            Folder::Pictures => "\u{f0976} ",
            Folder::Videos => "\u{f040b} ",
            Folder::Projects => "\u{f0169} ",
            Folder::Games => "\u{f0eb7} ",
            Folder::Work => "\u{f0814} ",
            Folder::Public => "\u{f0b9c} ",
            Folder::Templates => "\u{f0c83} ",
            Folder::Bin => "\u{f018d} ",
            Folder::Wallpapers => "\u{f0e09} ",
            Folder::Config => "\u{f08bb} ",
        },
        Icons::Unicode => match sort {
            Folder::Documents => "≡ ",
            Folder::Downloads => "↓ ",
            Folder::Music => "♪ ",
            Folder::Pictures => "▣ ",
            Folder::Videos => "▶ ",
            _ => "■ ",
        },
        Icons::Ascii => "# ",
    }
}

/// The home folder in the title.
pub fn home() -> &'static str {
    match Icons::current() {
        Icons::Nerd => "\u{f06a1} ",
        Icons::Unicode => "■ ",
        Icons::Ascii => "# ",
    }
}

/// A regular file of sort `k`.
pub fn file(k: FileKind) -> &'static str {
    match (Icons::current(), k) {
        (Icons::Nerd, FileKind::Plain) => "\u{f0224} ",
        (Icons::Nerd, FileKind::Exec) => "\u{f018d} ",
        (Icons::Nerd, FileKind::Archive) => "\u{f0ffa} ",
        (Icons::Nerd, FileKind::Image) => "\u{f0eb0} ",
        (Icons::Nerd, FileKind::Audio) => "\u{f0e2a} ",
        (Icons::Nerd, FileKind::Video) => "\u{f0e2c} ",
        (Icons::Nerd, FileKind::Code) => "\u{f102b} ",
        (Icons::Nerd, FileKind::Text) => "\u{f09ee} ",
        (Icons::Nerd, FileKind::Pdf) => "\u{f0226} ",
        (Icons::Nerd, FileKind::Config) => "\u{f107c} ",
        (Icons::Unicode, FileKind::Exec) => "* ",
        (Icons::Unicode, FileKind::Archive) => "▤ ",
        (Icons::Unicode, FileKind::Image) => "▣ ",
        (Icons::Unicode, FileKind::Audio) => "♪ ",
        (Icons::Unicode, FileKind::Video) => "▶ ",
        (Icons::Unicode, FileKind::Text | FileKind::Pdf) => "≡ ",
        (Icons::Unicode, _) => "· ",
        (Icons::Ascii, FileKind::Exec) => "* ",
        (Icons::Ascii, _) => ". ",
    }
}

/// A symbolic link.
pub fn link() -> &'static str {
    match Icons::current() {
        Icons::Nerd => "\u{f0339} ",
        _ => "@ ",
    }
}

/// A device, FIFO or socket.
pub fn special() -> &'static str {
    match Icons::current() {
        Icons::Nerd => "\u{f07e5} ",
        Icons::Unicode => "◇ ",
        Icons::Ascii => "= ",
    }
}

/// A view in the sidebar; without Nerd icons its key (it teaches the key).
pub fn view(v: View) -> &'static str {
    match (Icons::current(), v) {
        (Icons::Nerd, View::Recents) => "\u{f0150} ",
        (Icons::Nerd, View::Trash) => "\u{f0a7a} ",
        (Icons::Nerd, View::Pinned) => "\u{f0931} ",
        (Icons::Nerd, View::Devices) => "\u{f02ca} ",
        (Icons::Nerd, View::Settings) => "\u{f08bb} ",
        (_, View::Recents) => "H ",
        (_, View::Trash) => "T ",
        (_, View::Pinned) => "' ",
        (_, View::Devices) => "V ",
        (_, View::Settings) => ", ",
    }
}

/// The sort of disk `d`: removable media are mounted below `/run/media` or
/// `/media`, network shares and optical discs are told by their type.
pub fn disk_sort(d: &Disk) -> DiskSort {
    let fs = d.fstype.as_str();
    if matches!(
        fs,
        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "fuse.sshfs" | "9p"
    ) {
        DiskSort::Network
    } else if matches!(fs, "iso9660" | "udf") {
        DiskSort::Optical
    } else if d.mount_point.starts_with("/run/media") || d.mount_point.starts_with("/media") {
        DiskSort::Removable
    } else {
        DiskSort::Internal
    }
}

/// A disk in the sidebar and the devices view.
pub fn disk(d: &Disk) -> &'static str {
    match Icons::current() {
        Icons::Nerd => match disk_sort(d) {
            DiskSort::Internal => "\u{f02ca} ",
            DiskSort::Removable => "\u{f129f} ",
            DiskSort::Network => "\u{f08f3} ",
            DiskSort::Optical => "\u{f05ee} ",
        },
        Icons::Unicode => "▪ ",
        Icons::Ascii => "= ",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::theme::ascii;
    use ratatui::text::Span;

    const SORTS: [FileKind; 10] = [
        FileKind::Plain,
        FileKind::Exec,
        FileKind::Archive,
        FileKind::Image,
        FileKind::Audio,
        FileKind::Video,
        FileKind::Code,
        FileKind::Text,
        FileKind::Pdf,
        FileKind::Config,
    ];
    const VIEWS: [View; 5] = [
        View::Recents,
        View::Trash,
        View::Pinned,
        View::Devices,
        View::Settings,
    ];
    const NAMES: [&str; 16] = [
        "x",
        "Desktop",
        "Documents",
        "Downloads",
        "Music",
        "Pictures",
        "Videos",
        "Projects",
        "Games",
        "Work",
        "Public",
        "Templates",
        "bin",
        "Wallpapers",
        ".config",
        "MUSIC",
    ];

    fn disk(mount: &str, fstype: &str) -> Disk {
        Disk {
            name: String::new(),
            mount_point: mount.into(),
            fstype: fstype.to_owned(),
            total: 0,
            used: 0,
            free: 0,
        }
    }

    fn every() -> Vec<&'static str> {
        let mut all: Vec<&str> = SORTS.iter().map(|&k| file(k)).collect();
        all.extend(VIEWS.iter().map(|&v| view(v)));
        all.extend(NAMES.iter().flat_map(|n| {
            let n = n.as_bytes();
            [folder(n, false), folder(n, true), place(n)]
        }));
        all.extend([link(), special(), home()]);
        for (m, fs) in [
            ("/", "ext4"),
            ("/run/media/u/stick", "vfat"),
            ("/mnt/nas", "nfs4"),
            ("/mnt/cd", "iso9660"),
        ] {
            all.push(super::disk(&disk(m, fs)));
        }
        all
    }

    #[test]
    fn every_icon_is_two_cells_in_every_set() {
        for set in [Icons::Nerd, Icons::Unicode, Icons::Ascii] {
            set.set_current();
            for i in every() {
                assert_eq!(Span::raw(i).width(), 2, "{set:?} {i:?}");
                assert_eq!(i.chars().count(), 2, "{set:?} {i:?}");
                assert!(i.ends_with(' '), "{set:?} {i:?}");
            }
        }
        Icons::Ascii.set_current();
        assert!(every().iter().all(|i| i.is_ascii()));
        Icons::Unicode.set_current();
    }

    #[test]
    fn the_ascii_set_is_what_the_ascii_screen_makes_of_unicode_files() {
        for k in SORTS {
            Icons::Unicode.set_current();
            let u: String = file(k)
                .chars()
                .map(|c| if c.is_ascii() { c } else { ascii(c) })
                .collect();
            Icons::Ascii.set_current();
            assert_eq!(u, file(k), "{k:?}");
        }
        Icons::Unicode.set_current();
    }

    #[test]
    fn well_known_folders_and_disks_get_their_own_icon() {
        Icons::Nerd.set_current();
        assert_eq!(folder_of(b"Music"), Folder::Music);
        assert_eq!(folder_of(b"MUSIC"), Folder::Music);
        assert_eq!(folder_of(b"Musics"), Folder::Plain);
        assert_eq!(folder_of(b"music\xff"), Folder::Plain);
        assert_ne!(folder(b"Music", false), folder(b"x", false));
        assert_ne!(place(b"Music"), folder(b"Music", false));
        // In a list a folder never looks like a file.
        for n in NAMES {
            for k in SORTS {
                assert_ne!(folder(n.as_bytes(), false), file(k), "{n} {k:?}");
            }
        }
        assert_ne!(folder(b"x", true), folder(b"x", false));
        let all: std::collections::HashSet<_> = SORTS.iter().map(|&k| file(k)).collect();
        assert_eq!(all.len(), SORTS.len(), "every sort its own Nerd icon");
        assert_eq!(
            disk_sort(&disk("/run/media/u/s", "exfat")),
            DiskSort::Removable
        );
        assert_eq!(disk_sort(&disk("/media/s", "vfat")), DiskSort::Removable);
        assert_eq!(disk_sort(&disk("/mnt/nas", "cifs")), DiskSort::Network);
        assert_eq!(disk_sort(&disk("/mnt/cd", "udf")), DiskSort::Optical);
        assert_eq!(disk_sort(&disk("/", "btrfs")), DiskSort::Internal);
        assert_eq!(disk_sort(&disk("/run/mediax", "ext4")), DiskSort::Internal);
        Icons::Unicode.set_current();
        // Without Nerd icons a view shows its key.
        assert_eq!(view(View::Trash), "T ");
    }
}
