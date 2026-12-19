//! Recently used files: the desktop's `recently-used.xbel` (written by GTK
//! apps and others), read but never written.
//!
//! The file is untrusted input. A small parser of its own reads only the
//! `<bookmark href=".." added=".." modified=".." visited="..">` start tags
//! and skips everything else. A file with a DTD (`<!DOCTYPE`, `<!ENTITY`)
//! is refused as a whole, so no entity is ever defined or expanded; in
//! values only the five predefined XML entities are decoded. Only
//! `file://` addresses of this computer count, percent-decoded strictly.
//! Sizes are capped: the file, each address and the number of items.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, openat, statx};
use rustix::io::Errno;

use crate::core::fsops::STAT_MASK;

/// Largest file read (real ones are tens of KiB).
pub const MAX_FILE: usize = 4 << 20;
/// Items kept: the newest ones.
pub const MAX_ITEMS: usize = 1000;
/// `<bookmark>` tags looked at; the rest of a file is ignored.
const MAX_TAGS: usize = 100_000;
/// Longest `href` taken.
const MAX_HREF: usize = 8 << 10;
/// Longest decoded path.
const MAX_PATH: usize = 4096;

/// One recently used file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recent {
    pub path: PathBuf,
    /// When it was last used (seconds since 1970, UTC); `None` when the
    /// file has no valid date for it.
    pub when: Option<i64>,
}

/// What [`parse`] found: the items (newest first, at most [`MAX_ITEMS`])
/// and how many bookmarks were left out (not a local file, hostile).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    pub items: Vec<Recent>,
    pub skipped: usize,
}

/// `recently-used.xbel` in the data folder (`$XDG_DATA_HOME` or
/// `~/.local/share`).
pub fn file_in(data_home: &Path) -> PathBuf {
    data_home.join("recently-used.xbel")
}

/// Read and parse `file`. `Ok(None)` when there is no such file.
pub fn load(file: &Path) -> Result<Option<Parsed>, String> {
    let Some(data) = read(file)? else {
        return Ok(None);
    };
    parse(&data).map(Some)
}

/// The bytes of `file`: a regular file of this user, opened without
/// following a symlink (and without blocking on a FIFO), at most
/// [`MAX_FILE`] bytes.
fn read(file: &Path) -> Result<Option<Vec<u8>>, String> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match openat(CWD, file, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err("the recent files list is a link; not read".to_owned()),
        Err(e) => return Err(format!("cannot read the recent files list: {e}")),
    };
    let st = statx(&fd, "", AtFlags::EMPTY_PATH, STAT_MASK)
        .map_err(|e| format!("cannot read the recent files list: {e}"))?;
    if FileType::from_raw_mode(st.stx_mode.into()) != FileType::RegularFile {
        return Err("the recent files list is not a regular file; not read".to_owned());
    }
    if st.stx_uid != rustix::process::getuid().as_raw() {
        return Err("the recent files list belongs to another user; not read".to_owned());
    }
    let too_large = || "the recent files list is larger than 4 MiB; not read".to_owned();
    if st.stx_size > MAX_FILE as u64 {
        return Err(too_large());
    }
    let mut data = Vec::new();
    std::fs::File::from(fd)
        .take(MAX_FILE as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("cannot read the recent files list: {e}"))?;
    if data.len() > MAX_FILE {
        return Err(too_large());
    }
    Ok(Some(data))
}

/// The bookmarks in `data` (an XBEL file). Pure: no I/O. A DTD refuses
/// the whole file; a broken file gives the bookmarks before the break.
pub fn parse(data: &[u8]) -> Result<Parsed, String> {
    if has_dtd(data) {
        return Err("the recent files list declares a DTD; not read".to_owned());
    }
    let mut out = Parsed::default();
    // Path -> index in `items`, to merge doubles.
    let mut seen: HashMap<PathBuf, usize> = HashMap::new();
    let mut tags = 0;
    let mut i = 0;
    while let Some(lt) = find(data, i, b"<") {
        let rest = &data[lt..];
        let skip_to = |end: &[u8], from: usize| find(data, lt + from, end).map(|e| e + end.len());
        let next = if rest.starts_with(b"<!--") {
            skip_to(b"-->", 4)
        } else if rest.starts_with(b"<![CDATA[") {
            skip_to(b"]]>", 9)
        } else if rest.starts_with(b"<?") {
            skip_to(b"?>", 2)
        } else if is_tag(rest, b"bookmark") {
            tags += 1;
            if tags > MAX_TAGS {
                break;
            }
            let Some((attrs, end)) = attributes(data, lt + 1 + b"bookmark".len()) else {
                break;
            };
            match bookmark(&attrs) {
                Some(r) => match seen.get(&r.path) {
                    Some(&k) => {
                        let old = &mut out.items[k];
                        old.when = old.when.max(r.when);
                    }
                    None => {
                        seen.insert(r.path.clone(), out.items.len());
                        out.items.push(r);
                    }
                },
                None => out.skipped += 1,
            }
            Some(end)
        } else {
            Some(lt + 1)
        };
        // An unclosed comment, CDATA or instruction ends the file.
        let Some(next) = next else { break };
        i = next;
    }
    // Newest first; no date last; then by path, so the order is stable.
    // (Bytes, not `Path::cmp`: that splits every path into components.)
    fn bytes(r: &Recent) -> &[u8] {
        r.path.as_os_str().as_encoded_bytes()
    }
    let order = |a: &Recent, b: &Recent| b.when.cmp(&a.when).then_with(|| bytes(a).cmp(bytes(b)));
    if out.items.len() > MAX_ITEMS {
        out.skipped += out.items.len() - MAX_ITEMS;
        out.items.select_nth_unstable_by(MAX_ITEMS, order);
        out.items.truncate(MAX_ITEMS);
    }
    out.items.sort_unstable_by(order);
    Ok(out)
}

/// A document type or entity declaration anywhere (any letter case).
fn has_dtd(data: &[u8]) -> bool {
    data.windows(8).any(|w| {
        w[..2] == *b"<!"
            && (w[2..].eq_ignore_ascii_case(b"DOCTYP") || w[2..].eq_ignore_ascii_case(b"ENTITY"))
    })
}

/// Where `needle` (not empty) first starts in `data` at or after `from`.
fn find(data: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    let mut at = from;
    loop {
        at += data.get(at..)?.iter().position(|&c| c == needle[0])?;
        if data[at..].starts_with(needle) {
            return Some(at);
        }
        at += 1;
    }
}

/// `rest` starts with the start tag `<name` (not `<names`).
fn is_tag(rest: &[u8], name: &[u8]) -> bool {
    rest.get(1..=name.len()) == Some(name)
        && matches!(
            rest.get(name.len() + 1),
            Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
        )
}

/// A raw attribute: name and undecoded value.
type Attribute<'a> = (&'a [u8], &'a [u8]);

/// The attributes of the start tag whose name ends at `i`, as raw
/// (undecoded) values, and where the tag ends. `None` for a broken tag.
fn attributes(data: &[u8], mut i: usize) -> Option<(Vec<Attribute<'_>>, usize)> {
    let mut out = Vec::new();
    let space = |c: u8| matches!(c, b' ' | b'\t' | b'\r' | b'\n');
    loop {
        while space(*data.get(i)?) {
            i += 1;
        }
        match data.get(i..)? {
            [b'>', ..] => return Some((out, i + 1)),
            [b'/', b'>', ..] => return Some((out, i + 2)),
            _ => {}
        }
        let start = i;
        while data
            .get(i)
            .is_some_and(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b':' | b'.'))
        {
            i += 1;
        }
        let name = &data[start..i];
        while space(*data.get(i)?) {
            i += 1;
        }
        if name.is_empty() || *data.get(i)? != b'=' {
            return None;
        }
        i += 1;
        while space(*data.get(i)?) {
            i += 1;
        }
        let quote = *data.get(i)?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let end = data.get(i + 1..)?.iter().position(|&c| c == quote)? + i + 1;
        out.push((name, &data[i + 1..end]));
        i = end + 1;
    }
}

/// One `<bookmark>`: its local path and the newest valid date.
fn bookmark(attrs: &[Attribute]) -> Option<Recent> {
    let get = |n: &[u8]| attrs.iter().find(|(k, _)| *k == n).map(|(_, v)| *v);
    let href = unescape(get(b"href")?)?;
    let path = file_uri_path(&href).ok()?;
    let when = [&b"added"[..], b"modified", b"visited"]
        .iter()
        .filter_map(|n| unescape(get(n)?).as_deref().and_then(utc_seconds))
        .max();
    Some(Recent { path, when })
}

/// An attribute value with the five predefined entities decoded. Any
/// other `&` reference, a `<` or bytes that are not UTF-8: `None`.
fn unescape(raw: &[u8]) -> Option<String> {
    if raw.len() > MAX_HREF || raw.contains(&b'<') {
        return None;
    }
    let text = std::str::from_utf8(raw).ok()?;
    const ENTITIES: [(&str, char); 5] = [
        ("&amp;", '&'),
        ("&lt;", '<'),
        ("&gt;", '>'),
        ("&quot;", '"'),
        ("&apos;", '\''),
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        let tail = &rest[p..];
        let (entity, c) = ENTITIES.iter().find(|(e, _)| tail.starts_with(e))?;
        out.push(*c);
        rest = &tail[entity.len()..];
    }
    out.push_str(rest);
    Some(out)
}

/// The path of a `file://` address of this computer (host empty or
/// `localhost`). Decoded strictly; refused: a query or fragment, a bad,
/// NUL or `/` (`%2F`) escape, control characters, bytes that are not UTF-8, empty, `.` or
/// `..` parts (also when encoded), and paths longer than 4096 bytes.
pub fn file_uri_path(uri: &str) -> Result<PathBuf, &'static str> {
    if uri.len() > MAX_HREF {
        return Err("address too long");
    }
    let rest = uri.strip_prefix("file://").ok_or("not a local file")?;
    let slash = rest.find('/').ok_or("no path")?;
    let (host, path) = rest.split_at(slash);
    if !host.is_empty() && host != "localhost" {
        return Err("on another computer");
    }
    if path.contains(['?', '#']) {
        return Err("not a plain path");
    }
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let raw = path.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            let (Some(&h), Some(&l)) = (raw.get(i + 1), raw.get(i + 2)) else {
                return Err("bad %-escape");
            };
            let (Some(h), Some(l)) = (hex(h), hex(l)) else {
                return Err("bad %-escape");
            };
            // A real path part never holds a `/`: an encoded one is hostile.
            if h << 4 | l == b'/' {
                return Err("encoded slash");
            }
            bytes.push(h << 4 | l);
            i += 3;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    if bytes.len() > MAX_PATH {
        return Err("path too long");
    }
    if bytes.iter().any(|&c| c < 0x20 || c == 0x7f) {
        return Err("control character");
    }
    let mut text = String::from_utf8(bytes).map_err(|_| "not UTF-8")?;
    if text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    if text
        .split('/')
        .skip(1)
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err("not a plain path");
    }
    Ok(PathBuf::from(text))
}

/// `YYYY-MM-DDTHH:MM:SS` with optional `.fraction`, then `Z` (UTC), as
/// seconds since 1970. Anything else: `None`.
pub fn utc_seconds(v: &str) -> Option<i64> {
    let (main, tail) = v.split_at_checked(19)?;
    let fraction = tail.strip_suffix('Z')?;
    if !(fraction.is_empty()
        || fraction.len() > 1
            && fraction.len() <= 10
            && fraction.starts_with('.')
            && fraction[1..].bytes().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let shape = main.bytes().enumerate().all(|(i, c)| match i {
        4 | 7 => c == b'-',
        10 => c == b'T',
        13 | 16 => c == b':',
        _ => c.is_ascii_digit(),
    });
    if !shape {
        return None;
    }
    let n = |r: std::ops::Range<usize>| main[r].parse::<i64>().ok();
    let (year, month, day) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hour, min, sec) = (n(11..13)?, n(14..16)?, n(17..19)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let ok = (1..=12).contains(&month)
        && (1..=days_in[month as usize - 1]).contains(&day)
        && hour < 24
        && min < 60
        && sec < 61;
    if !ok {
        return None;
    }
    // Days since 1970-01-01 (proleptic Gregorian calendar).
    let (y, m) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    fn xbel(bookmarks: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xbel version=\"1.0\"\n \
             xmlns:bookmark=\"http://www.freedesktop.org/standards/desktop-bookmarks\">\n\
             {bookmarks}</xbel>\n"
        )
    }

    fn mark(href: &str, modified: &str) -> String {
        format!(
            "  <bookmark href=\"{href}\" added=\"2026-01-01T00:00:00.000000Z\" \
             modified=\"{modified}\" visited=\"2026-01-01T00:00:00.000000Z\">\n    \
             <info><metadata owner=\"http://freedesktop.org\"><mime:mime-type type=\"text/plain\"/>\
             </metadata></info>\n  </bookmark>\n"
        )
    }

    fn paths(p: &Parsed) -> Vec<&str> {
        p.items.iter().map(|r| r.path.to_str().unwrap()).collect()
    }

    #[test]
    fn reads_local_files_newest_first_and_merges_doubles() {
        let data = xbel(
            &[
                mark("file:///home/u/old.txt", "2026-03-01T10:00:00.123456Z"),
                mark("file:///home/u/new%20one.txt", "2026-12-11T17:28:05Z"),
                mark(
                    "file://localhost/home/u/a&amp;b.txt",
                    "2026-06-01T00:00:00Z",
                ),
                mark("file:///home/u/old.txt", "2026-09-01T10:00:00Z"),
                mark("file:///home/u/Dir/", "2026-02-01T00:00:00Z"),
            ]
            .concat(),
        );
        let p = parse(data.as_bytes()).unwrap();
        assert_eq!(
            paths(&p),
            [
                "/home/u/new one.txt",
                "/home/u/old.txt",
                "/home/u/a&b.txt",
                "/home/u/Dir"
            ]
        );
        assert_eq!(p.items[0].when, Some(1_797_010_085));
        assert_eq!(p.items[1].when, utc_seconds("2026-09-01T10:00:00Z"));
        assert_eq!(p.skipped, 0);
    }

    #[test]
    fn a_dtd_refuses_the_whole_file() {
        let laughs = "<?xml version=\"1.0\"?>\n<!DOCTYPE lolz [\n<!ENTITY lol \"lol\">\n\
                      <!ENTITY lol2 \"&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;\">\n]>\n\
                      <xbel><bookmark href=\"file:///x/&lol2;\" modified=\"2026-01-01T00:00:00Z\"/></xbel>";
        let external = "<!DOCTYPE x [<!ENTITY e SYSTEM \"file:///etc/passwd\">]>\
                        <xbel><bookmark href=\"file:///&e;\"/></xbel>";
        let lower = "<!doctype x><xbel><bookmark href=\"file:///a\"/></xbel>";
        let late = xbel(&format!("{}<!ENTITY x \"y\">", mark("file:///a", "")));
        for bad in [laughs, external, lower, &late] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_the_five_xml_entities_are_decoded() {
        for (href, ok) in [
            ("file:///a&amp;b&lt;&gt;&quot;&apos;", Some("/a&b<>\"'")),
            ("file:///a&custom;", None),
            ("file:///a&#47;b", None),
            ("file:///a&#x2F;b", None),
            ("file:///a&amp", None),
            ("file:///a&", None),
        ] {
            let p = parse(xbel(&mark(href, "2026-01-01T00:00:00Z")).as_bytes()).unwrap();
            assert_eq!(paths(&p).first().copied(), ok, "{href}");
        }
        // Raw `<` inside a value: not taken.
        let raw = "<xbel><bookmark href='file:///a<b'/></xbel>";
        assert!(parse(raw.as_bytes()).unwrap().items.is_empty());
    }

    #[test]
    fn hostile_addresses_are_refused() {
        for uri in [
            "file:///a/%00b",
            "file:///a/%zz",
            "file:///a/%2",
            "file:///a/%ff",
            "file:///a/%c3",
            "file:///a/%2e%2e/etc/passwd",
            "file:///a/%2E/b",
            "file:///home/u/evil%2fname",
            "file:///home/u/evil%2Fname",
            "file:///%2Fetc/passwd",
            "file:///a/../b",
            "file:///a/./b",
            "file:///a//b",
            "file:///a/%0Ab",
            "file:///a/%1b[2Jb",
            "file:///a/\u{7f}b",
            "file://evil.com/etc/passwd",
            "file://localhost.evil/x",
            "file:relative/x",
            "file:/one-slash",
            "file://",
            "file:///",
            "file:///a?q=1",
            "file:///a#frag",
            "FILE:///a",
            "http://example.com/a",
            "trash:///a",
            "sftp://host/a",
            "",
        ] {
            assert!(file_uri_path(uri).is_err(), "{uri:?}");
        }
        let long = format!("file:///{}", "a/".repeat(2100));
        assert!(file_uri_path(&long).is_err());
        let huge = format!("file:///{}", "a".repeat(9000));
        assert!(file_uri_path(&huge).is_err());
        assert_eq!(
            file_uri_path("file:///h%C3%A9/%25/x%20y").unwrap(),
            PathBuf::from("/hé/%/x y")
        );
    }

    #[test]
    fn broken_files_give_what_came_before_the_break() {
        let good = mark("file:///ok", "2026-01-01T00:00:00Z");
        for broken in [
            format!("<xbel>{good}<bookmark href=\"file:///cut"),
            format!("<xbel>{good}<bookmark href=\"file:///x\" modified"),
            format!("<xbel>{good}<bookmark href=file:///noquote>"),
            format!("<xbel>{good}<bookmark href=\"file:///x\""),
            format!("<xbel>{good}<!-- never closed <bookmark href=\"file:///y\"/>"),
            format!("<xbel>{good}<![CDATA[ <bookmark href=\"file:///y\"/>"),
        ] {
            let p = parse(broken.as_bytes()).unwrap();
            assert_eq!(paths(&p), ["/ok"], "{broken}");
        }
        // Bookmarks inside a comment or CDATA do not count.
        let hidden = format!(
            "<xbel><!-- <bookmark href=\"file:///c\"/> --><![CDATA[<bookmark href=\"file:///d\"/>]]>\
             <?pi <bookmark href=\"file:///e\"/> ?><bookmarks href=\"file:///f\"/>{good}</xbel>"
        );
        assert_eq!(paths(&parse(hidden.as_bytes()).unwrap()), ["/ok"]);
        for junk in [
            &b""[..],
            b"<",
            b"<<<<>>>>",
            b"not xml at all",
            b"\xff\xfe<\x00b\x00",
            b"<bookmark",
        ] {
            assert!(parse(junk).unwrap().items.is_empty());
        }
        // Bytes that are not UTF-8 in a value: that bookmark only.
        let mut mixed = b"<xbel><bookmark href=\"file:///\xff\"/>".to_vec();
        mixed.extend_from_slice(good.as_bytes());
        let p = parse(&mixed).unwrap();
        assert_eq!((paths(&p), p.skipped), (vec!["/ok"], 1));
    }

    #[test]
    fn many_bookmarks_keep_the_newest_thousand() {
        let mut body = String::new();
        for i in 0..20_000 {
            let day = 1 + i % 28;
            let month = 1 + (i / 28) % 12;
            let date = format!("2025-{month:02}-{day:02}T00:00:{:02}Z", i % 60);
            body.push_str(&format!(
                "<bookmark href=\"file:///f/{i}\" modified=\"{date}\"/>\n"
            ));
        }
        let data = xbel(&body);
        // The best of three runs: a busy machine can slow one run down, but
        // a slow parser (e.g. quadratic) is slow every time.
        let mut best = std::time::Duration::MAX;
        for _ in 0..3 {
            let start = std::time::Instant::now();
            let p = parse(data.as_bytes()).unwrap();
            best = best.min(start.elapsed());
            assert_eq!((p.items.len(), p.skipped), (MAX_ITEMS, 19_000));
            assert!(p.items.windows(2).all(|w| w[0].when >= w[1].when));
        }
        assert!(best.as_millis() < 500, "parsing took {best:?} (best of 3)");
    }

    #[test]
    fn dates_must_be_exact_utc() {
        assert_eq!(utc_seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(utc_seconds("2000-02-29T12:00:00.5Z"), Some(951_825_600));
        assert_eq!(
            utc_seconds("2026-12-11T17:28:05.123456Z"),
            Some(1_797_010_085)
        );
        for bad in [
            "2026-12-11T17:28:05",
            "2026-12-11T17:28:05+01:00",
            "2026-12-11 17:28:05Z",
            "2026-13-01T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2026-12-11T24:00:00Z",
            "2026-12-11T17:28:05.Z",
            "2026-12-11T17:28:05.12345678901Z",
            "2026-12-1aT17:28:05Z",
            "+026-12-11T17:28:05Z",
            "",
            "é026-12-11T17:28:05Z",
        ] {
            assert_eq!(utc_seconds(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_file_must_be_a_regular_file_of_this_user_and_small() {
        let t = TestDir::new();
        assert_eq!(load(&t.path("none.xbel")), Ok(None));
        t.write(
            "ok.xbel",
            xbel(&mark("file:///a", "2026-01-01T00:00:00Z")).as_bytes(),
        );
        assert_eq!(load(&t.path("ok.xbel")).unwrap().unwrap().items.len(), 1);
        std::os::unix::fs::symlink(t.path("ok.xbel"), t.path("link.xbel")).unwrap();
        assert!(load(&t.path("link.xbel")).unwrap_err().contains("link"));
        std::fs::create_dir(t.path("dir.xbel")).unwrap();
        assert!(load(&t.path("dir.xbel")).is_err());
        rustix::fs::mknodat(
            CWD,
            t.path("fifo.xbel"),
            FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        let err = load(&t.path("fifo.xbel")).unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
        let big = std::fs::File::create(t.path("big.xbel")).unwrap();
        big.set_len(MAX_FILE as u64 + 1).unwrap();
        assert!(load(&t.path("big.xbel")).unwrap_err().contains("4 MiB"));
    }
}
