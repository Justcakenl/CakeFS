//! What `f` in Files looks for, and how a name is compared: part of the
//! name, the letters in order (`rprt` finds `report.pdf`), or a glob on
//! the whole name (`*.pdf`). Case is ignored unless the query has a
//! capital itself (smart case). The names themselves come from the name
//! index ([`crate::files::index`]).

use std::cell::RefCell;

/// Threads of a background pool, at most.
pub const MAX_THREADS: usize = 4;

/// A rayon pool for background work: at most [`MAX_THREADS`], and one
/// core left free for the screen and the keys.
pub fn background_pool(name: &'static str) -> Result<rayon::ThreadPool, String> {
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get().saturating_sub(1))
        .clamp(1, MAX_THREADS);
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(move |_| name.to_owned())
        .build()
        .map_err(|e| e.to_string())
}

/// Lowercase `name` into `out`, keeping its length: ASCII, and a letter
/// whose lowercase has as many UTF-8 bytes (`Ä` to `ä`); other characters
/// stay, and each byte of invalid UTF-8 becomes `?`. So the result is
/// always valid UTF-8. True when it differs from `name` or keeps a
/// capital (one whose lowercase is longer): a name with a capital always
/// says so.
pub fn fold_into(out: &mut Vec<u8>, name: &[u8]) -> bool {
    if name.is_ascii() {
        let start = out.len();
        out.extend(name.iter().map(u8::to_ascii_lowercase));
        return out[start..] != *name;
    }
    let Ok(text) = std::str::from_utf8(name) else {
        out.extend(name.iter().map(|&b| {
            if b.is_ascii() {
                b.to_ascii_lowercase()
            } else {
                b'?'
            }
        }));
        return true;
    };
    let mut differs = false;
    let mut buf = [0; 4];
    for c in text.chars() {
        let mut low = c.to_lowercase();
        let l = match (low.next(), low.next()) {
            (Some(l), None) if l.len_utf8() == c.len_utf8() => l,
            _ => c,
        };
        differs |= l != c || l.is_uppercase();
        out.extend_from_slice(l.encode_utf8(&mut buf).as_bytes());
    }
    differs
}

/// One bit per ASCII letter, `.`, `-`, `_` and space, one for any digit
/// and one for any other byte: which bytes a (folded) name holds. A name
/// can only match when it has every bit of the query.
pub fn mask_of(bytes: &[u8]) -> u32 {
    let mut m = 0u32;
    for &c in bytes {
        m |= 1
            << match c {
                b'a'..=b'z' => c - b'a',
                b'0'..=b'9' => 26,
                b'.' => 27,
                b'-' => 28,
                b'_' => 29,
                b' ' => 30,
                _ => 31,
            };
    }
    m
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    /// `*`: any run of characters, also none.
    Star,
    /// `?`: one character.
    One,
    /// `[...]`: one character in (or with `!`/`^`: not in) the ranges.
    Class(bool, Vec<(char, char)>),
    Char(char),
}

/// What a glob checks, when it has a simple shape.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Shape {
    /// Only stars: every name.
    All,
    /// `*text`: ends with it.
    Suffix(String),
    /// `text*`: starts with it.
    Prefix(String),
    /// `*text*`: holds it.
    Holds(String),
    /// Anything else: the tokens.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum How {
    /// Part of the name, else its letters in order.
    Name,
    /// The whole name matches.
    Glob { tokens: Vec<Token>, shape: Shape },
}

/// What was typed, ready to compare with names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    /// A capital in it: compared with the names as written.
    pub exact: bool,
    /// The query as compared (folded unless `exact`).
    text: String,
    /// The mask bits a name must have.
    pub need: u32,
    how: How,
}

/// How a search goes about it (see [`Query::plan`]).
#[derive(Clone, Copy)]
pub enum Plan<'a> {
    /// One byte that the mask tells exactly (not a digit: those share a
    /// bit).
    Single(u8),
    /// Names that hold this text (a glob's: always [`CONTAINS`]): one
    /// search over many names at once.
    Holds { text: &'a str, glob: bool },
    /// Every name (a glob of only stars).
    All,
    /// Name by name.
    Each,
}

/// How well a name matches (lower is better): the name itself, starts
/// with it, contains it, has its letters in order. A glob match is
/// [`CONTAINS`].
pub const SAME: u8 = 0;
pub const PREFIX: u8 = 1;
pub const CONTAINS: u8 = 2;
pub const IN_ORDER: u8 = 3;

impl Query {
    /// `None` when there is nothing to look for.
    pub fn parse(text: &str) -> Option<Query> {
        if text.is_empty() {
            return None;
        }
        let exact = text.chars().any(char::is_uppercase);
        let mut folded = Vec::with_capacity(text.len());
        fold_into(&mut folded, text.as_bytes());
        // `fold_into` keeps valid UTF-8 valid.
        let folded = String::from_utf8(folded).unwrap_or_default();
        let source = if exact {
            text.to_owned()
        } else {
            folded.clone()
        };
        if !text.contains(['*', '?', '[']) {
            return Some(Query {
                exact,
                need: mask_of(folded.as_bytes()),
                how: How::Name,
                text: source,
            });
        }
        let tokens = glob_tokens(&source.chars().collect::<Vec<_>>());
        let mut literal = Vec::new();
        for t in &tokens {
            if let Token::Char(c) = t {
                let mut buf = [0; 4];
                fold_into(&mut literal, c.encode_utf8(&mut buf).as_bytes());
            }
        }
        Some(Query {
            exact,
            need: mask_of(&literal),
            how: How::Glob {
                shape: shape_of(&tokens),
                tokens,
            },
            text: source,
        })
    }

    /// See [`Plan`].
    pub fn plan(&self) -> Plan<'_> {
        match &self.how {
            How::Name => match self.text.as_bytes() {
                &[c] if !self.exact && matches!(c, b'a'..=b'z' | b'.' | b'-' | b'_' | b' ') => {
                    Plan::Single(c)
                }
                _ => Plan::Holds {
                    text: &self.text,
                    glob: false,
                },
            },
            How::Glob {
                shape: Shape::Holds(t),
                ..
            } => Plan::Holds {
                text: t,
                glob: true,
            },
            How::Glob {
                shape: Shape::All, ..
            } => Plan::All,
            How::Glob { .. } => Plan::Each,
        }
    }

    /// Names with the letters in order may match too (when few hold the
    /// text): a plain query of more than one character.
    pub fn in_order(&self) -> bool {
        self.how == How::Name && self.text.chars().nth(1).is_some()
    }

    /// Only a name with a capital can match (a plain query with one):
    /// see [`fold_into`].
    pub fn needs_capital(&self) -> bool {
        self.exact && self.how == How::Name
    }

    /// Every name this query matches is also matched by `prev` (the same
    /// query typed on), so only `prev`'s hits need a look.
    pub fn narrows(&self, prev: &Query) -> bool {
        self.how == How::Name
            && prev.how == How::Name
            && self.exact == prev.exact
            && self.text.starts_with(&prev.text)
    }

    /// How `name` holds the text of a plain query (or matches a glob):
    /// not the letters in order. `name` is the folded name, or the name as
    /// written when [`Query::exact`].
    pub fn holds(&self, name: &[u8]) -> Option<u8> {
        match &self.how {
            How::Name => position_class(name, self.text.as_bytes()),
            How::Glob { tokens, shape } => {
                let hit = match shape {
                    Shape::All => true,
                    Shape::Suffix(t) => name.ends_with(t.as_bytes()),
                    Shape::Prefix(t) => name.starts_with(t.as_bytes()),
                    Shape::Holds(t) => find(name, t.as_bytes()).is_some(),
                    Shape::Other => glob_bytes(tokens, name),
                };
                hit.then_some(CONTAINS)
            }
        }
    }

    /// A plain query's characters come in `name` in order.
    pub fn letters(&self, name: &[u8]) -> bool {
        self.how == How::Name && in_order(name, &self.text)
    }

    /// How `name` matches (see [`SAME`] ...), `None` when it does not.
    #[cfg(test)]
    pub fn class(&self, name: &[u8]) -> Option<u8> {
        self.holds(name)
            .or_else(|| self.letters(name).then_some(IN_ORDER))
    }
}

/// The simple shapes of a glob: stars only around one literal text.
fn shape_of(tokens: &[Token]) -> Shape {
    let star = |t: Option<&Token>| t == Some(&Token::Star);
    let (lead, trail) = (star(tokens.first()), star(tokens.last()));
    let inner = &tokens[usize::from(lead)..tokens.len() - usize::from(trail && tokens.len() > 1)];
    if inner.is_empty() {
        return Shape::All;
    }
    let mut text = String::new();
    for t in inner {
        match t {
            Token::Char(c) => text.push(*c),
            _ => return Shape::Other,
        }
    }
    match (lead, trail) {
        (true, true) => Shape::Holds(text),
        (true, false) => Shape::Suffix(text),
        (false, true) => Shape::Prefix(text),
        (false, false) => Shape::Other,
    }
}

/// Where `q` first occurs in `name`.
fn find(name: &[u8], q: &[u8]) -> Option<usize> {
    let (&first, rest) = q.split_first()?;
    let last = name.len().checked_sub(q.len())?;
    (0..=last).find(|&i| name[i] == first && name[i + 1..i + q.len()] == *rest)
}

/// The name itself, starts with, or holds the text.
fn position_class(name: &[u8], q: &[u8]) -> Option<u8> {
    Some(match find(name, q)? {
        0 if name.len() == q.len() => SAME,
        0 => PREFIX,
        _ => CONTAINS,
    })
}

/// The characters of `q` come in `name` in order.
fn in_order(name: &[u8], q: &str) -> bool {
    if q.is_ascii() {
        // ASCII bytes never occur inside a multi-byte character.
        let q = q.as_bytes();
        let mut k = 0;
        for &b in name {
            if b == q[k] {
                k += 1;
                if k == q.len() {
                    return true;
                }
            }
        }
        return false;
    }
    let mut want = q.chars().peekable();
    for c in String::from_utf8_lossy(name).chars() {
        if want.peek() == Some(&c) {
            want.next();
        }
    }
    want.peek().is_none()
}

/// The tokens of a glob (case already as wanted).
fn glob_tokens(chars: &[char]) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '*' => {
                if tokens.last() != Some(&Token::Star) {
                    tokens.push(Token::Star);
                }
            }
            '?' => tokens.push(Token::One),
            '[' => match class(&chars[i..]) {
                Some((token, used)) => {
                    tokens.push(token);
                    i += used;
                }
                // No closing `]`: a plain `[`.
                None => tokens.push(Token::Char('[')),
            },
            c => tokens.push(Token::Char(c)),
        }
    }
    tokens
}

/// The class after a `[`: the token and how many characters it used
/// (up to and with the `]`). A `]` right after `[` or `[!` is a member.
fn class(chars: &[char]) -> Option<(Token, usize)> {
    let mut i = 0;
    let negated = matches!(chars.first(), Some('!' | '^'));
    if negated {
        i += 1;
    }
    let mut ranges = Vec::new();
    let mut first = true;
    loop {
        let c = *chars.get(i)?;
        if c == ']' && !first {
            return Some((Token::Class(negated, ranges), i + 1));
        }
        first = false;
        match (chars.get(i + 1), chars.get(i + 2)) {
            (Some('-'), Some(&end)) if end != ']' => {
                ranges.push((c, end));
                i += 3;
            }
            _ => {
                ranges.push((c, c));
                i += 1;
            }
        }
    }
}

std::thread_local! {
    static CHARS: RefCell<Vec<char>> = const { RefCell::new(Vec::new()) };
}

/// A glob on a name: ASCII names byte by byte, others by character
/// (invalid UTF-8 lossily), without allocating per name.
fn glob_bytes(tokens: &[Token], name: &[u8]) -> bool {
    if name.is_ascii() {
        return glob(tokens, name);
    }
    CHARS.with_borrow_mut(|buf| {
        buf.clear();
        buf.extend(String::from_utf8_lossy(name).chars());
        glob(tokens, buf)
    })
}

/// Glob match without recursion: on a mismatch only the last `*` takes
/// one more character, so the work is at most tokens x characters (no
/// exponential backtracking, whatever the pattern).
fn glob<C: Copy + Into<char>>(tokens: &[Token], name: &[C]) -> bool {
    let one = |t: &Token, c: char| match t {
        Token::One => true,
        Token::Char(x) => *x == c,
        Token::Class(negated, ranges) => ranges.iter().any(|&(a, b)| a <= c && c <= b) != *negated,
        Token::Star => false,
    };
    let (mut t, mut n) = (0, 0);
    // The last `*`: its token index and the name index it is tried at.
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if t < tokens.len() && tokens[t] == Token::Star {
            star = Some((t, n));
            t += 1;
        } else if t < tokens.len() && one(&tokens[t], name[n].into()) {
            t += 1;
            n += 1;
        } else if let Some((st, sn)) = star {
            t = st + 1;
            n = sn + 1;
            star = Some((st, sn + 1));
        } else {
            return false;
        }
    }
    tokens[t..].iter().all(|x| *x == Token::Star)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// How `text` matches `name` as the index compares it (mask first).
    fn class_of(text: &str, name: &[u8]) -> Option<u8> {
        let q = Query::parse(text).unwrap();
        let mut folded = Vec::new();
        fold_into(&mut folded, name);
        let hay = if q.exact { name } else { &folded };
        if mask_of(&folded) & q.need != q.need {
            assert_eq!(q.class(hay), None, "the mask refused a match: {text}");
            return None;
        }
        q.class(hay)
    }

    fn matches(text: &str, name: &[u8]) -> bool {
        class_of(text, name).is_some()
    }

    #[test]
    fn plain_text_is_part_of_the_name_or_its_letters_in_order() {
        assert_eq!(class_of("report", b"report"), Some(SAME));
        assert_eq!(class_of("rep", b"Report.pdf"), Some(PREFIX));
        assert_eq!(class_of("port", b"my-REPORT.txt"), Some(CONTAINS));
        assert_eq!(class_of("rprt", b"report.pdf"), Some(IN_ORDER));
        assert_eq!(class_of("rprt", b"tprr"), None);
        assert!(!matches("rep", b"re"));
        assert!(Query::parse("").is_none());
        // Non-ASCII, both ways of case.
        assert!(matches("é", "CAFÉ".as_bytes()));
        assert!(matches("cf", "Café".as_bytes()));
        assert!(matches("äg", "ÄRGER".as_bytes()));
        assert!(!matches("ég", "café".as_bytes()));
    }

    #[test]
    fn a_capital_makes_the_query_exact() {
        assert!(matches("Rep", b"Report"));
        assert!(!matches("Rep", b"report"));
        assert!(matches("rep", b"REPORT"));
        assert!(matches("RPT", b"REPORT"));
        assert!(!matches("RPT", b"report"));
        assert!(matches("Ä", "ÄRGER".as_bytes()) && !matches("Ä", "ärger".as_bytes()));
        assert!(matches("*.JPG", b"cat.JPG") && !matches("*.JPG", b"cat.jpg"));
    }

    #[test]
    fn globs_match_the_whole_name() {
        assert!(matches("*.jpg", b"cat.jpg") && matches("*.jpg", b"CAT.Jpg"));
        assert!(!matches("*.jpg", b"cat.jpg.bak") && !matches("*.jpg", b"catjpg"));
        assert!(matches("ca?.txt", b"cat.txt") && !matches("ca?.txt", b"ca.txt"));
        assert!(!matches("ca?.txt", b"cart.txt"));
        assert!(matches("[a-c]*[!0-9]", b"backup") && !matches("[a-c]*[!0-9]", b"backup1"));
        assert!(!matches("[a-c]*[!0-9]", b"dog"));
        assert!(matches("[]x]?", b"]a") && matches("[]x]?", b"xa") && !matches("[]x]?", b"ya"));
        assert!(matches("a[b", b"a[b") && !matches("a[b", b"ab"));
        assert!(matches("*", b"anything") && matches("**", b"x"));
        assert!(
            matches("*b*", &[0xff, b'b', 0xfe]),
            "invalid UTF-8 matches lossily"
        );
        assert!(matches("*é", "CAFÉ".as_bytes()));
        // The simple shapes.
        assert!(matches("rep*", b"Report.pdf") && !matches("rep*", b"my-report"));
        assert!(matches("*port*", b"my-report.pdf") && !matches("*port*", b"pot"));
        assert!(matches("*.PDF", b"A.PDF") && !matches("*.PDF", b"a.pdf"));
        assert!(matches("[", b"[") && !matches("[", b"[x"));
    }

    #[test]
    fn a_longer_query_narrows_a_shorter_one() {
        let q = |t: &str| Query::parse(t).unwrap();
        assert!(q("repo").narrows(&q("rep")));
        assert!(!q("rep").narrows(&q("repo")));
        assert!(!q("Repo").narrows(&q("rep")), "exact is another search");
        assert!(!q("rep*").narrows(&q("rep")));
    }

    #[test]
    fn one_plain_byte_and_capitals_are_known_ahead() {
        let q = |t: &str| Query::parse(t).unwrap();
        let single = |t: &str| match q(t).plan() {
            Plan::Single(c) => Some(c),
            _ => None,
        };
        assert_eq!((single("e"), single(".")), (Some(b'e'), Some(b'.')));
        assert_eq!(
            (single("E"), single("é"), single("*"), single("ab")),
            (None, None, None, None)
        );
        assert_eq!(single("7"), None);
        assert!(matches!(
            q("*.pdf*").plan(),
            Plan::Holds {
                text: ".pdf",
                glob: true
            }
        ));
        assert!(matches!(
            q("rep").plan(),
            Plan::Holds {
                text: "rep",
                glob: false
            }
        ));
        assert!(matches!(q("*.pdf").plan(), Plan::Each));
        assert!(matches!(q("**").plan(), Plan::All));
        assert!(
            q("Rep").needs_capital() && !q("rep").needs_capital() && !q("[!A]*").needs_capital()
        );
        assert!(q("rp").in_order() && !q("r").in_order() && !q("*rp").in_order());
    }

    #[test]
    fn folding_keeps_the_length() {
        for name in [
            "ÄRGER".as_bytes(),
            "Zürich".as_bytes(),
            b"bad\xffname",
            "İSTANBUL".as_bytes(),
            b"PLAIN",
        ] {
            let mut out = Vec::new();
            assert!(fold_into(&mut out, name));
            assert_eq!(out.len(), name.len());
            assert!(std::str::from_utf8(&out).is_ok());
        }
        let mut out = Vec::new();
        assert!(!fold_into(&mut out, b"plain"));
        assert!(!fold_into(&mut out, "café".as_bytes()));
        // A capital with a longer lowercase stays, and says so.
        assert!(fold_into(&mut out, "ẞ".as_bytes()));
    }

    #[test]
    fn a_nasty_glob_stays_fast() {
        let q = Query::parse("*a*a*a*a*a*a*a*a*b").unwrap();
        let name = vec![b'a'; 4096];
        let t = Instant::now();
        for _ in 0..100 {
            assert!(q.class(&name).is_none());
        }
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    }
}
