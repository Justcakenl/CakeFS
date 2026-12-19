//! Names typed by the user for a new or renamed entry. Checked before
//! anything is logged or touched on disk.

use std::fmt;

/// Longest name Linux file systems accept, in bytes.
pub const MAX_BYTES: usize = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadName {
    Empty,
    Slash,
    Nul,
    Dots,
    TooLong(usize),
    /// New line, tab, escape and other control characters: they would
    /// break the screen and could forge lines in the action log.
    Control,
}

impl fmt::Display for BadName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BadName::Empty => write!(f, "the name is empty"),
            BadName::Slash => write!(f, "a name cannot contain '/'"),
            BadName::Nul => write!(f, "a name cannot contain a NUL byte"),
            BadName::Dots => write!(f, "'.' and '..' are not allowed"),
            BadName::TooLong(n) => write!(f, "the name is {n} bytes; at most {MAX_BYTES}"),
            BadName::Control => write!(
                f,
                "a name cannot contain control characters (like a new line)"
            ),
        }
    }
}

/// Accept `name` as a single, plain file name.
pub fn check(name: &str) -> Result<(), BadName> {
    if name.is_empty() {
        return Err(BadName::Empty);
    }
    if name == "." || name == ".." {
        return Err(BadName::Dots);
    }
    if name.contains('/') {
        return Err(BadName::Slash);
    }
    if name.contains('\0') {
        return Err(BadName::Nul);
    }
    if name.chars().any(char::is_control) {
        return Err(BadName::Control);
    }
    if name.len() > MAX_BYTES {
        return Err(BadName::TooLong(name.len()));
    }
    Ok(())
}

/// `old` -> `new` changes only the case of letters (one item under two
/// spellings on a folder that ignores case).
pub fn only_case(old: &[u8], new: &[u8]) -> bool {
    match (std::str::from_utf8(old), std::str::from_utf8(new)) {
        (Ok(a), Ok(b)) => a != b && a.to_lowercase() == b.to_lowercase(),
        _ => false,
    }
}

/// `name` with ` (n)` before its extension: `a.txt` -> `a (2).txt`,
/// `notes` -> `notes (2)`, `.bashrc` -> `.bashrc (2)`, `end.` -> `end. (2)`.
/// A name that would get longer than [`MAX_BYTES`] is shortened before the
/// number, never inside a character; `None` if even that does not fit.
pub fn numbered(name: &str, n: u32) -> Option<String> {
    // The extension: after the last dot, not a leading dot, not empty.
    let split = match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => i,
        _ => name.len(),
    };
    let (stem, ext) = name.split_at(split);
    let number = format!(" ({n})");
    let room = MAX_BYTES.checked_sub(number.len() + ext.len())?;
    let mut cut = stem.len().min(room);
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    if cut == 0 {
        return None;
    }
    let out = format!("{}{number}{ext}", &stem[..cut]);
    check(&out).ok().map(|()| out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_case_needs_the_same_letters() {
        assert!(only_case(b"A.txt", b"a.txt"));
        assert!(only_case("Ä.txt".as_bytes(), "ä.txt".as_bytes()));
        assert!(!only_case(b"a.txt", b"a.txt"));
        assert!(!only_case(b"a.txt", b"b.txt"));
        assert!(!only_case(b"\xffA", b"\xffa"));
    }

    #[test]
    fn numbered_names_keep_the_extension_and_fit() {
        assert_eq!(numbered("a.txt", 2).as_deref(), Some("a (2).txt"));
        assert_eq!(numbered("a.tar.gz", 3).as_deref(), Some("a.tar (3).gz"));
        assert_eq!(numbered("notes", 2).as_deref(), Some("notes (2)"));
        assert_eq!(numbered(".bashrc", 2).as_deref(), Some(".bashrc (2)"));
        assert_eq!(numbered("end.", 2).as_deref(), Some("end. (2)"));
        assert_eq!(numbered("x y.é", 10).as_deref(), Some("x y (10).é"));
        // 250 bytes: still fits with " (2)" (254 bytes).
        let n = numbered(&format!("{}.txt", "x".repeat(246)), 2).unwrap();
        assert_eq!(n.len(), 254);
        // 254 bytes: shortened before the number, to exactly 255 bytes.
        let long = format!("{}.txt", "x".repeat(250));
        let n = numbered(&long, 2).unwrap();
        assert_eq!(n.len(), MAX_BYTES);
        assert!(n.ends_with("x (2).txt"), "{n}");
        // Multi-byte characters are never cut in half.
        let wide = format!("{}.md", "語".repeat(84)); // 255 bytes
        let n = numbered(&wide, 2).unwrap();
        assert!(n.len() <= MAX_BYTES && n.ends_with("語 (2).md"), "{n}");
        // An extension too long to leave room for the name: no name.
        let ext_only = format!("a.{}", "e".repeat(252));
        assert_eq!(numbered(&ext_only, 2), None);
        // Names that are not allowed stay not allowed.
        assert_eq!(numbered("a\nb", 2), None);
    }

    #[test]
    fn plain_names_pass() {
        for ok in [
            "a",
            "notes.txt",
            ".hidden",
            "...",
            "-starts-with-dash",
            "with space",
            "日本語",
            " trailing ",
            &"x".repeat(MAX_BYTES),
        ] {
            assert_eq!(check(ok), Ok(()), "{ok:?}");
        }
    }

    #[test]
    fn bad_names_are_refused() {
        assert_eq!(check(""), Err(BadName::Empty));
        assert_eq!(check("."), Err(BadName::Dots));
        assert_eq!(check(".."), Err(BadName::Dots));
        assert_eq!(check("a/b"), Err(BadName::Slash));
        assert_eq!(check("/"), Err(BadName::Slash));
        assert_eq!(check("../x"), Err(BadName::Slash));
        assert_eq!(check("a\0b"), Err(BadName::Nul));
        for c in [
            "a\nb",
            "a\rb",
            "tab\t",
            "esc\x1b[31m",
            "del\x7f",
            "c1\u{85}",
        ] {
            assert_eq!(check(c), Err(BadName::Control), "{c:?}");
        }
        assert_eq!(check(&"x".repeat(256)), Err(BadName::TooLong(256)));
        // 86 three-byte characters are 258 bytes.
        assert_eq!(check(&"語".repeat(86)), Err(BadName::TooLong(258)));
        assert!(BadName::Control.to_string().contains("new line"));
    }
}
