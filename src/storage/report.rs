//! `-s --json`: the scan as a JSON report on stdout, for scripts.
//!
//! Only reads the tree of the scan. No JSON library: strings are escaped
//! here. A name that is not valid UTF-8 is written with U+FFFD in place of
//! the bad bytes (so every JSON parser reads it) and, next to it, the exact
//! bytes in hex (`name_hex`, `path_hex`). The report stays small on any
//! tree: at most [`TOP`] entries of the folder and [`TOP`] largest files.

use std::fmt::Write as _;

use crate::storage::largest;
use crate::storage::scan::Options;
use crate::storage::tree::{Kind, ROOT, Tree, flag};

/// At most this many entries of the scanned folder and largest files.
pub const TOP: usize = 100;
/// Changes when a field changes meaning or goes away (new fields may come).
const VERSION: u32 = 1;

/// Append `bytes` as a JSON string (with the quotes).
fn string(out: &mut String, bytes: &[u8]) {
    out.push('"');
    for c in String::from_utf8_lossy(bytes).chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `"key": "<bytes>"`, and `"key_hex": "<hex>"` when they are not UTF-8.
fn field(out: &mut String, key: &str, bytes: &[u8]) {
    let _ = write!(out, "\"{key}\": ");
    string(out, bytes);
    if std::str::from_utf8(bytes).is_err() {
        let _ = write!(out, ", \"{key}_hex\": \"");
        for b in bytes {
            let _ = write!(out, "{b:02x}");
        }
        out.push('"');
    }
}

fn kind(k: Kind) -> &'static str {
    match k {
        Kind::File => "file",
        Kind::Dir => "dir",
        Kind::Symlink => "symlink",
        Kind::Other => "other",
    }
}

/// The report of `tree`, scanned with `opts` in `seconds` with `errors`
/// entries that could not be read.
pub fn json(tree: &Tree, opts: &Options, errors: u64, seconds: f64) -> String {
    let root = tree.node(ROOT);
    let mut out = String::with_capacity(32 * 1024);
    let _ = write!(out, "{{\n  \"version\": {VERSION},\n  ");
    field(&mut out, "path", &tree.path(ROOT));
    let _ = write!(
        out,
        ",\n  \"apparent_size\": {},\n  \"one_file_system\": {},\n  \"size\": {},\n  \"items\": {},\n  \"errors\": {errors},\n  \"seconds\": {seconds:.3},\n",
        opts.apparent_size,
        opts.one_file_system,
        { root.size },
        { root.items },
    );
    // What is right in the folder, biggest first (as the Storage view).
    let mut entries: Vec<u32> = tree
        .children(ROOT)
        .filter(|&c| tree.node(c).flags & flag::DELETED == 0)
        .collect();
    entries.sort_unstable_by(|&a, &b| {
        let (na, nb) = (tree.node(a), tree.node(b));
        { nb.size }
            .cmp(&{ na.size })
            .then_with(|| tree.name(a).cmp(tree.name(b)))
    });
    let omitted = entries.len().saturating_sub(TOP);
    out.push_str("  \"entries\": [");
    for (i, &c) in entries.iter().take(TOP).enumerate() {
        let n = tree.node(c);
        out.push_str(if i == 0 { "\n    {" } else { ",\n    {" });
        field(&mut out, "name", tree.name(c));
        let _ = write!(
            out,
            ", \"kind\": \"{}\", \"size\": {}, \"items\": {}",
            kind(n.kind),
            { n.size },
            { n.items }
        );
        if n.flags & flag::OTHER_FS != 0 {
            out.push_str(", \"other_file_system\": true");
        }
        if n.flags & flag::ERROR != 0 {
            out.push_str(", \"error\": true");
        }
        out.push('}');
    }
    out.push_str(if entries.is_empty() {
        "],\n"
    } else {
        "\n  ],\n"
    });
    let _ = writeln!(out, "  \"entries_omitted\": {omitted},");
    out.push_str("  \"largest_files\": [");
    let files = largest::largest(tree, TOP);
    for (i, &(size, node)) in files.iter().enumerate() {
        out.push_str(if i == 0 { "\n    {" } else { ",\n    {" });
        field(&mut out, "path", &tree.path(node));
        let _ = write!(out, ", \"size\": {size}}}");
    }
    out.push_str(if files.is_empty() {
        "]\n}\n"
    } else {
        "\n  ]\n}\n"
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::scan::{self, Progress};
    use crate::testdir::TestDir;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    fn esc(bytes: &[u8]) -> String {
        let mut s = String::new();
        string(&mut s, bytes);
        s
    }

    #[test]
    fn strings_are_escaped_and_bad_bytes_are_kept_in_hex() {
        assert_eq!(esc(b"plain"), "\"plain\"");
        assert_eq!(esc(b"a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(
            esc(b"l1\nl2\tx\r\x01\x1f\x7f"),
            "\"l1\\nl2\\tx\\r\\u0001\\u001f\x7f\""
        );
        assert_eq!(esc("été ✓".as_bytes()), "\"été ✓\"");
        let mut s = String::new();
        field(&mut s, "name", b"ok");
        assert_eq!(s, "\"name\": \"ok\"");
        s.clear();
        field(&mut s, "name", b"bad\xff\"");
        assert_eq!(
            s,
            "\"name\": \"bad\u{fffd}\\\"\", \"name_hex\": \"626164ff22\""
        );
    }

    #[test]
    fn the_report_lists_the_folder_and_the_largest_files() {
        let t = TestDir::new();
        t.write("data/big/a.bin", &[1; 30_000]);
        t.write("data/small.txt", &[1; 1_000]);
        t.write("data/q\"uote\nname", &[1; 2_000]);
        std::fs::write(
            t.path("data").join(OsStr::from_bytes(b"raw\xff")),
            [1; 3_000],
        )
        .unwrap();
        for i in 0..120 {
            t.write(&format!("data/many/f{i}"), &[1; 10]);
        }
        let opts = Options {
            apparent_size: true,
            ..Options::default()
        };
        let root = scan::open_root(&t.path("data"), &opts).unwrap();
        let tree = scan::scan(root, &opts, &Progress::default());
        let r = json(&tree, &opts, 0, 0.25);
        let path = t.path("data").display().to_string();
        assert!(r.starts_with("{\n  \"version\": 1,\n"), "{r}");
        assert!(r.contains(&format!("\"path\": \"{path}\",")));
        assert!(r.contains("\"apparent_size\": true,\n  \"one_file_system\": false,"));
        assert!(r.contains("\"seconds\": 0.250,") && r.contains("\"errors\": 0,"));
        // Folder entries: biggest first, with the escaped names.
        let at = |s: &str| r.find(s).unwrap_or_else(|| panic!("{s} not in {r}"));
        assert!(
            at("\"name\": \"big\", \"kind\": \"dir\", \"size\": 30000")
                < at("\"name\": \"raw\u{fffd}\"")
        );
        assert!(r.contains("\"name\": \"raw\u{fffd}\", \"name_hex\": \"726177ff\", \"kind\": \"file\", \"size\": 3000"));
        assert!(r.contains("\"name\": \"q\\\"uote\\nname\", \"kind\": \"file\""));
        assert!(r.contains("\"entries_omitted\": 0,"));
        // The largest files of the whole tree: at most TOP, biggest first.
        let files = &r[at("\"largest_files\"")..];
        assert_eq!(files.matches("\"path\": ").count(), TOP);
        assert!(files.find(&format!("{path}/big/a.bin")).unwrap() < files.find("_hex").unwrap());
        assert!(r.ends_with("\n  ]\n}\n"));
        // A folder with many entries: at most TOP, the rest counted.
        let root = scan::open_root(&t.path("data/many"), &opts).unwrap();
        let many = scan::scan(root, &opts, &Progress::default());
        let r = json(&many, &opts, 2, 1.0);
        assert_eq!(
            r[..r.find("\"largest_files\"").unwrap()]
                .matches("\"name\": ")
                .count(),
            TOP
        );
        assert!(r.contains("\"entries_omitted\": 20,") && r.contains("\"errors\": 2,"));
        // An empty folder.
        t.write("empty/.keep", b"");
        std::fs::remove_file(t.path("empty/.keep")).unwrap();
        let root = scan::open_root(&t.path("empty"), &opts).unwrap();
        let empty = scan::scan(root, &opts, &Progress::default());
        let r = json(&empty, &opts, 0, 0.0);
        assert!(
            r.contains("\"entries\": [],\n  \"entries_omitted\": 0,\n  \"largest_files\": []\n}\n"),
            "{r}"
        );
    }
}
