//! What sort of regular file an entry is, for its icon and color in Files.
//! Decided only from the mode bits and the name, never from the content.
//! Folders, links and special files are told apart before this (by
//! [`crate::files::dir::Kind`]); here the executable bit comes first, so an
//! executable named `cat.jpg` shows as a program, and only then the
//! extension: the exact part after the last dot, from fixed lists.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Plain,
    Exec,
    Archive,
    Image,
    Audio,
    Video,
    Code,
    Text,
    Pdf,
    /// Settings files (`toml`, `yaml`, `conf`, ...).
    Config,
}

const ARCHIVE: &[&[u8]] = &[
    b"7z", b"bz2", b"cab", b"cpio", b"deb", b"gz", b"iso", b"jar", b"lz", b"lz4", b"lzma", b"rar",
    b"rpm", b"tar", b"tbz2", b"tgz", b"txz", b"tzst", b"xz", b"zip", b"zst",
];
const IMAGE: &[&[u8]] = &[
    b"avif", b"bmp", b"gif", b"heic", b"heif", b"ico", b"jpeg", b"jpg", b"jxl", b"png", b"svg",
    b"tif", b"tiff", b"webp",
];
const AUDIO: &[&[u8]] = &[
    b"aac", b"aif", b"aiff", b"flac", b"m4a", b"mid", b"midi", b"mp3", b"ogg", b"opus", b"wav",
    b"wma",
];
const VIDEO: &[&[u8]] = &[
    b"3gp", b"avi", b"flv", b"m4v", b"mkv", b"mov", b"mp4", b"mpeg", b"mpg", b"ogv", b"webm",
    b"wmv",
];
const CODE: &[&[u8]] = &[
    b"bash", b"c", b"cc", b"cpp", b"cs", b"css", b"fish", b"go", b"h", b"hpp", b"html", b"java",
    b"js", b"jsx", b"kt", b"lua", b"php", b"pl", b"py", b"rb", b"rs", b"scss", b"sh", b"sql",
    b"swift", b"ts", b"tsx", b"xml", b"zsh",
];
const TEXT: &[&[u8]] = &[
    b"csv", b"doc", b"docx", b"epub", b"log", b"md", b"odt", b"org", b"rst", b"rtf", b"tex",
    b"tsv", b"txt",
];
const PDF: &[&[u8]] = &[b"pdf"];
const CONFIG: &[&[u8]] = &[
    b"cfg", b"conf", b"desktop", b"ini", b"json", b"service", b"toml", b"yaml", b"yml",
];

/// The sort of a regular file named `name` (`exec`: any execute bit set).
pub fn of(name: &[u8], exec: bool) -> FileKind {
    if exec {
        return FileKind::Exec;
    }
    // A leading dot alone (".bashrc") is a hidden name, not an extension.
    let Some(dot) = name.iter().rposition(|&b| b == b'.').filter(|&d| d > 0) else {
        return FileKind::Plain;
    };
    let ext = &name[dot + 1..];
    let mut low = [0u8; 8];
    if ext.is_empty() || ext.len() > low.len() {
        return FileKind::Plain;
    }
    for (d, s) in low.iter_mut().zip(ext) {
        *d = s.to_ascii_lowercase();
    }
    let ext = &low[..ext.len()];
    let lists: [(&[&[u8]], FileKind); 8] = [
        (ARCHIVE, FileKind::Archive),
        (IMAGE, FileKind::Image),
        (AUDIO, FileKind::Audio),
        (VIDEO, FileKind::Video),
        (CODE, FileKind::Code),
        (TEXT, FileKind::Text),
        (PDF, FileKind::Pdf),
        (CONFIG, FileKind::Config),
    ];
    lists
        .iter()
        .find(|(list, _)| list.contains(&ext))
        .map_or(FileKind::Plain, |&(_, kind)| kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_execute_bit_wins_then_only_exact_extensions_count() {
        assert_eq!(of(b"cat.jpg", true), FileKind::Exec);
        assert_eq!(of(b"run", true), FileKind::Exec);
        assert_eq!(of(b"cat.jpg", false), FileKind::Image);
        assert_eq!(of(b"Holiday.JPG", false), FileKind::Image);
        assert_eq!(of(b"backup.tar.gz", false), FileKind::Archive);
        assert_eq!(of(b"song.flac", false), FileKind::Audio);
        assert_eq!(of(b"film.mkv", false), FileKind::Video);
        assert_eq!(of(b"main.rs", false), FileKind::Code);
        assert_eq!(of(b"steam.desktop", false), FileKind::Config);
        assert_eq!(of(b"Cargo.toml", false), FileKind::Config);
        assert_eq!(of(b"notes.txt", false), FileKind::Text);
        assert_eq!(of(b"Report.PDF", false), FileKind::Pdf);
        // Never a part of a name or of an extension.
        for name in [
            &b"jpg"[..],
            b"notjpg",
            b"photo.jpgx",
            b"photo.xjpg",
            b"jpg.backup",
            b".jpg",
            b"trailing.",
            b"long.abcdefghij",
            b"bericht.txt.gpg",
        ] {
            assert_eq!(of(name, false), FileKind::Plain, "{}", name.escape_ascii());
        }
        // Not UTF-8: still only the bytes after the last dot.
        assert_eq!(of(b"\xff\xfe.png", false), FileKind::Image);
    }
}
