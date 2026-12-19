//! Key bindings: every action of Files and Storage has a name and a key,
//! and `key.<name> = <key>[, <key>]` in the config file gives it other
//! keys. A key pressed is translated to the action's default key before
//! the views see it, so every action keeps its own code path (the same
//! question, path check, dry run and log); a default key whose action was
//! moved does nothing. With no `key.*` lines nothing is translated.
//!
//! Fixed, never translated: arrows, Enter, Esc, Tab, Backspace, PgUp/PgDn,
//! Home/End, Ctrl-C, the digits 1-9 of Files, dialogs and text fields.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Where a key is pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// The Files view, its other lists (trash, recents, ...) and its menu.
    Files,
    /// The Storage view and its disk list.
    Storage,
}

/// Name, default key and what it does.
pub type Action = (&'static str, char, &'static str);

pub const FILES: &[Action] = &[
    ("quit", 'q', "Quit"),
    ("help", '?', "Help"),
    ("settings", ',', "Settings"),
    ("up", 'k', "Up"),
    ("down", 'j', "Down"),
    ("top", 'g', "Top"),
    ("bottom", 'G', "Bottom"),
    ("open-here", 'l', "Open the folder here"),
    ("back", 'h', "Close / go up"),
    ("open", 'o', "Open with the default app"),
    ("copy-path", 'y', "Copy the path"),
    ("sort", 's', "Sort by name, size, date"),
    ("reverse", 'S', "Reverse the sort"),
    ("hidden", '.', "Hidden files on/off"),
    ("filter", '/', "Filter"),
    ("find", 'f', "Find below this folder"),
    ("refresh", 'F', "Index the names again (in Find)"),
    ("sidebar", 'b', "Sidebar on/off"),
    ("preview", 'p', "Preview on/off"),
    ("mark", ' ', "Mark"),
    ("mark-all", 'a', "Mark all"),
    ("invert", 'i', "Invert the marks"),
    ("rename", 'r', "Rename"),
    ("new-folder", 'n', "New folder"),
    ("new-file", 'N', "New file"),
    ("undo", 'u', "Undo"),
    ("trash-view", 'T', "The trash"),
    ("recents", 'H', "Recent files"),
    ("pinned", '\'', "Pinned folders"),
    ("devices", 'V', "Devices"),
    ("terminal", 't', "Terminal here"),
    ("properties", 'I', "Properties"),
    ("pin", 'P', "Pin / unpin"),
    ("analyze", 'A', "Analyze in Storage"),
    ("copy-to", 'c', "Copy to ..."),
    ("move-to", 'm', "Move to ..."),
    ("clip-copy", 'C', "Copy to the clipboard"),
    ("clip-cut", 'M', "Cut to the clipboard"),
    ("paste", 'v', "Paste"),
    ("trash", 'd', "Move to the trash"),
    ("delete", 'D', "Delete permanently (asks)"),
    ("restore", 'R', "Restore (in the trash)"),
    ("empty-trash", 'E', "Empty the trash (asks)"),
];

pub const STORAGE: &[Action] = &[
    ("quit", 'q', "Quit / back"),
    ("help", '?', "Help"),
    ("settings", ',', "Settings"),
    ("up", 'k', "Up"),
    ("down", 'j', "Down"),
    ("top", 'g', "Top"),
    ("bottom", 'G', "Bottom"),
    ("open-here", 'l', "Open the folder"),
    ("back", 'h', "Go up"),
    ("open", 'o', "Open with the default app"),
    ("copy-path", 'y', "Copy the path"),
    ("show-in-files", 'f', "Show the folder in Files"),
    ("sort", 's', "Sort by size, name, date, items"),
    ("reverse", 'S', "Reverse the sort"),
    ("hidden", '.', "Hidden files on/off"),
    ("filter", '/', "Search"),
    ("mark", ' ', "Mark"),
    ("mark-all", 'a', "Mark all"),
    ("invert", 'i', "Invert the marks"),
    ("copy-to", 'c', "Copy to ..."),
    ("move-to", 'm', "Move to ..."),
    ("trash", 'd', "Move to the trash"),
    ("delete", 'D', "Delete permanently (asks)"),
    ("clean-up", 'x', "Clean-up suggestions"),
    ("duplicates", 'F', "Find duplicates"),
    ("largest", 'L', "The largest files"),
    ("rescan", 'r', "Scan this folder again"),
    ("growth", 'n', "What grew since an earlier scan"),
];

pub fn actions(g: Group) -> &'static [Action] {
    match g {
        Group::Files => FILES,
        Group::Storage => STORAGE,
    }
}

/// A key as bound: a character or F1-F12, with Ctrl or Alt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Press {
    pub code: KeyCode,
    pub ctrl: bool,
    pub alt: bool,
}

impl Press {
    /// Hard to press by accident: a capital letter, Ctrl, Alt or F1-F12
    /// (what deleting for good may be bound to).
    pub fn strong(&self) -> bool {
        self.ctrl
            || self.alt
            || match self.code {
                KeyCode::Char(c) => c.is_uppercase(),
                _ => true,
            }
    }

    pub const fn plain(c: char) -> Press {
        Press {
            code: KeyCode::Char(c),
            ctrl: false,
            alt: false,
        }
    }

    /// The key pressed; `None` for keys that are never translated.
    pub fn of(k: &KeyEvent) -> Option<Press> {
        let code = match k.code {
            KeyCode::Char(c) => KeyCode::Char(c),
            KeyCode::F(n) => KeyCode::F(n),
            _ => return None,
        };
        Some(Press {
            code,
            ctrl: k.modifiers.contains(KeyModifiers::CONTROL),
            alt: k.modifiers.contains(KeyModifiers::ALT),
        })
    }

    /// `x`, `Space`, `C-x`, `A-x`, `F5`.
    pub fn parse(text: &str) -> Result<Press, String> {
        let t = text.trim();
        let (ctrl, alt, rest) = match t {
            _ if t.len() > 2 && t.starts_with("C-") => (true, false, &t[2..]),
            _ if t.len() > 2 && t.starts_with("A-") => (false, true, &t[2..]),
            _ => (false, false, t),
        };
        let code = if rest == "Space" {
            KeyCode::Char(' ')
        } else if let Some(n) = rest.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()) {
            if !(1..=12).contains(&n) {
                return Err(format!("'{t}' is not a key (F1 to F12)"));
            }
            KeyCode::F(n)
        } else {
            let mut chars = rest.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if !c.is_control() && c != ' ' && c != '#' => KeyCode::Char(c),
                _ => return Err(format!("'{t}' is not a key (x, Space, C-x, A-x, F1-F12)")),
            }
        };
        let p = Press { code, ctrl, alt };
        if p.ctrl && p.code == KeyCode::Char('c') {
            return Err("C-c always quits".to_owned());
        }
        Ok(p)
    }

    pub fn name(&self) -> String {
        let key = match self.code {
            KeyCode::Char(' ') => "Space".to_owned(),
            KeyCode::Char(c) => c.to_string(),
            KeyCode::F(n) => format!("F{n}"),
            _ => "?".to_owned(),
        };
        match (self.ctrl, self.alt) {
            (true, _) => format!("C-{key}"),
            (_, true) => format!("A-{key}"),
            _ => key,
        }
    }
}

/// The bindings of one group that differ from the defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Map {
    /// Key pressed -> the default key of its action.
    to_default: Vec<(Press, char)>,
    /// Default keys of moved actions: they do nothing now.
    moved: Vec<char>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keymap {
    files: Map,
    storage: Map,
    /// The `key.*` lines that are in use, as (name, keys) for Settings.
    pub lines: Vec<(String, Vec<Press>)>,
}

/// One `key.<name> = <keys>` line of the config file.
pub struct KeyLine {
    pub line: usize,
    pub name: String,
    pub value: String,
}

impl Keymap {
    /// The keymap of `lines`. A bad line (unknown name, no key, a fixed
    /// key, a key another action has) is reported and that action keeps
    /// its default key.
    pub fn build(lines: &[KeyLine], problems: &mut Vec<String>) -> Keymap {
        let mut wanted: Vec<(usize, &str, Vec<Press>)> = Vec::new();
        for l in lines {
            let name = l.name.as_str();
            if !FILES.iter().chain(STORAGE).any(|a| a.0 == name) {
                problems.push(format!("line {}: unknown action 'key.{name}'", l.line));
                continue;
            }
            let mut keys = Vec::new();
            let mut bad = None;
            for part in l.value.split(',') {
                match Press::parse(part) {
                    Ok(p) if !keys.contains(&p) => keys.push(p),
                    Ok(_) => {}
                    Err(e) => bad = bad.or(Some(e)),
                }
            }
            if let Some(e) = bad.or_else(|| keys.is_empty().then(|| "no key".to_owned())) {
                problems.push(format!("line {}: key.{name}: {e}", l.line));
                continue;
            }
            if keys
                .iter()
                .any(|p| matches!(p.code, KeyCode::Char('1'..='9')) && !p.ctrl && !p.alt)
            {
                problems.push(format!(
                    "line {}: key.{name}: 1 to 9 open the home folders",
                    l.line
                ));
                continue;
            }
            if matches!(name, "delete" | "empty-trash") && keys.iter().any(|p| !p.strong()) {
                problems.push(format!("line {}: key.{name}: {STRONG}", l.line));
                continue;
            }
            // A later line for the same action wins.
            wanted.retain(|w| w.1 != name);
            wanted.push((l.line, name, keys));
        }
        // Per group, drop the later of two lines that want one key, until
        // none clash there; a line refused in one group still counts in
        // the other.
        let mut kept: Vec<Vec<(usize, &str, Vec<Press>)>> = Vec::new();
        let mut refused: Vec<(usize, Group, String)> = Vec::new();
        for g in [Group::Files, Group::Storage] {
            let mut w: Vec<(usize, &str, Vec<Press>)> = wanted
                .iter()
                .filter(|w| actions(g).iter().any(|a| a.0 == w.1))
                .cloned()
                .collect();
            while let Some((line, why)) = first_clash(g, &w) {
                refused.push((line, g, why));
                w.retain(|x| x.0 != line);
            }
            kept.push(w);
        }
        refused.sort_by_key(|r| r.0);
        for (i, (line, g, why)) in refused.iter().enumerate() {
            if i > 0 && refused[i - 1].0 == *line {
                continue;
            }
            let name = wanted.iter().find(|w| w.0 == *line).map_or("", |w| w.1);
            let everywhere = refused.iter().filter(|r| r.0 == *line).count()
                == [Group::Files, Group::Storage]
                    .iter()
                    .filter(|g| actions(**g).iter().any(|a| a.0 == name))
                    .count();
            if everywhere {
                problems.push(why.clone());
            } else {
                let (place, default) = match g {
                    Group::Files => (
                        "Files",
                        actions(*g)
                            .iter()
                            .find(|a| a.0 == name)
                            .map_or(' ', |a| a.1),
                    ),
                    Group::Storage => (
                        "Storage",
                        actions(*g)
                            .iter()
                            .find(|a| a.0 == name)
                            .map_or(' ', |a| a.1),
                    ),
                };
                problems.push(format!(
                    "{why} in {place}; {name} keeps {} there",
                    Press::plain(default).name()
                ));
            }
        }
        let map = |g: Group, wanted: &[(usize, &str, Vec<Press>)]| {
            let mut m = Map::default();
            for (_, name, keys) in wanted {
                let Some(&(_, default, _)) = actions(g).iter().find(|a| a.0 == *name) else {
                    continue;
                };
                for k in keys {
                    m.to_default.push((*k, default));
                }
                m.moved.push(default);
            }
            m
        };
        let mut lines: Vec<(String, Vec<Press>)> = Vec::new();
        for (_, n, k) in kept.iter().flatten() {
            if !lines.iter().any(|l| l.0 == *n) {
                lines.push(((*n).to_owned(), k.clone()));
            }
        }
        Keymap {
            files: map(Group::Files, &kept[0]),
            storage: map(Group::Storage, &kept[1]),
            lines,
        }
    }

    fn map(&self, g: Group) -> &Map {
        match g {
            Group::Files => &self.files,
            Group::Storage => &self.storage,
        }
    }

    /// The key the views get for `k`, or `None`: the default key of a
    /// moved action does nothing.
    pub fn translate(&self, g: Group, k: KeyEvent) -> Option<KeyEvent> {
        let m = self.map(g);
        if m.to_default.is_empty() {
            return Some(k);
        }
        let Some(p) = Press::of(&k) else {
            return Some(k);
        };
        if let Some(&(_, d)) = m.to_default.iter().find(|(q, _)| *q == p) {
            return Some(KeyEvent::new(KeyCode::Char(d), KeyModifiers::NONE));
        }
        match p.code {
            // The views read C-d and A-d as d: those go with it.
            KeyCode::Char(c) if m.moved.contains(&c) => None,
            _ => Some(k),
        }
    }

    /// The keys of the action whose default key is `default`.
    pub fn keys_of(&self, g: Group, default: char) -> Vec<Press> {
        let m = self.map(g);
        if !m.moved.contains(&default) {
            return vec![Press::plain(default)];
        }
        m.to_default
            .iter()
            .filter(|(_, d)| *d == default)
            .map(|(p, _)| *p)
            .collect()
    }

    /// A key label of the help or a status bar (`c  m`, `q  Esc`) with
    /// every moved default key replaced by its action's first key.
    pub fn show(&self, g: Group, label: &str) -> String {
        let m = self.map(g);
        if m.moved.is_empty() {
            return label.to_owned();
        }
        let mut out = String::with_capacity(label.len());
        for (i, token) in label.split(' ').enumerate() {
            if i > 0 {
                out.push(' ');
            }
            let mut chars = token.chars();
            let one = match (chars.next(), chars.next()) {
                (Some(c), None) => Some(c),
                _ if token == "Space" => Some(' '),
                _ => None,
            };
            match one.filter(|c| m.moved.contains(c)) {
                Some(c) => out.push_str(&self.keys_of(g, c)[0].name()),
                None => out.push_str(token),
            }
        }
        out
    }
}

/// One change of the key lines: an action's new keys, `None` = back to
/// its default key.
pub type Change = (String, Option<Vec<Press>>);

/// A change asked for on the Keys screen (written as `key.*` lines).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyEdit {
    pub changes: Vec<Change>,
    /// Every `key.*` line goes: all keys back to their defaults.
    pub all: bool,
}

impl KeyEdit {
    /// What is written, for the log and the message: `key.trash = x`,
    /// `key.trash back to d`, `every key back to its default`.
    pub fn summary(&self) -> String {
        if self.all {
            return "every key back to its default".to_owned();
        }
        let parts: Vec<String> = self
            .changes
            .iter()
            .map(|(name, keys)| match keys {
                Some(k) => format!("key.{name} = {}", names(k)),
                None => format!(
                    "key.{name} back to {}",
                    default_of(name).map_or_else(String::new, |d| Press::plain(d).name())
                ),
            })
            .collect();
        parts.join("; ")
    }
}

/// What a key pressed on the Keys screen would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proposal {
    /// The key is free: save this.
    Set(Vec<Change>),
    /// The key is another action's: only after `s`, swap the two.
    Clash {
        key: Press,
        owner: &'static str,
        label: &'static str,
        swap: Vec<Change>,
    },
    /// Not possible, and why.
    Refused(String),
}

/// Keys as written in a `key.*` line: `x, C-n`.
pub fn names(keys: &[Press]) -> String {
    keys.iter().map(Press::name).collect::<Vec<_>>().join(", ")
}

/// The default key of action `name`.
pub fn default_of(name: &str) -> Option<char> {
    FILES
        .iter()
        .chain(STORAGE)
        .find(|a| a.0 == name)
        .map(|a| a.1)
}

/// Every action once (Files first, then the ones only Storage has), with
/// what it does.
pub fn all_actions() -> Vec<(&'static str, &'static str)> {
    let mut out: Vec<(&'static str, &'static str)> = FILES.iter().map(|a| (a.0, a.2)).collect();
    for a in STORAGE {
        if !out.iter().any(|o| o.0 == a.0) {
            out.push((a.0, a.2));
        }
    }
    out
}

/// What a permanent delete may be bound to.
const STRONG: &str = "deleting for good needs a capital letter, C-x, A-x or F1-F12";

impl Keymap {
    /// The keys of action `name`: its line, else its default key.
    pub fn keys_named(&self, name: &str) -> Vec<Press> {
        match self.lines.iter().find(|l| l.0 == name) {
            Some((_, k)) => k.clone(),
            None => default_of(name).map(Press::plain).into_iter().collect(),
        }
    }

    /// Action `name` has a `key.*` line in use.
    pub fn changed(&self, name: &str) -> bool {
        self.lines.iter().any(|l| l.0 == name)
    }

    /// The action of group `g` that key `p` starts, if any.
    fn answers(&self, g: Group, p: Press) -> Option<&'static str> {
        let m = self.map(g);
        let default = match m.to_default.iter().find(|(q, _)| *q == p) {
            Some(&(_, d)) => d,
            None => match p.code {
                KeyCode::Char(c) if !p.ctrl && !p.alt && !m.moved.contains(&c) => c,
                _ => return None,
            },
        };
        actions(g).iter().find(|a| a.1 == default).map(|a| a.0)
    }

    /// What key `p` for action `name` would do: never a silent overwrite.
    pub fn propose(&self, name: &str, p: Press) -> Proposal {
        if Press::parse(&p.name()).ok() != Some(p) {
            return Proposal::Refused(format!("{} cannot be bound to an action", p.name()));
        }
        if matches!(p.code, KeyCode::Char('1'..='9')) && !p.ctrl && !p.alt {
            return Proposal::Refused("1 to 9 open the home folders".to_owned());
        }
        if matches!(name, "delete" | "empty-trash") && !p.strong() {
            return Proposal::Refused(format!("{}: {STRONG}", p.name()));
        }
        let old = self.keys_named(name);
        if old == [p] {
            return Proposal::Refused(format!("{} is already its key", p.name()));
        }
        let set = vec![(name.to_owned(), Some(vec![p]))];
        let owner = [Group::Files, Group::Storage]
            .into_iter()
            .filter(|g| actions(*g).iter().any(|a| a.0 == name))
            .find_map(|g| self.answers(g, p).filter(|o| *o != name).map(|o| (g, o)));
        match owner {
            None => Proposal::Set(set),
            Some((g, owner)) => {
                let label = actions(g).iter().find(|a| a.0 == owner).map_or("", |a| a.2);
                let mut swap = set;
                swap.push((owner.to_owned(), Some(old)));
                Proposal::Clash {
                    key: p,
                    owner,
                    label,
                    swap,
                }
            }
        }
    }

    /// The keymap with `changes` on top of the lines in use, or why not:
    /// every rule of the config file holds, and a change that would make a
    /// new problem (a key two actions want, a weak delete key) is refused
    /// whole. A change to exactly the default key removes the line.
    pub fn with_changes(&self, changes: &[Change]) -> Result<Keymap, String> {
        let to_lines = |lines: &[(String, Vec<Press>)]| -> Vec<KeyLine> {
            lines
                .iter()
                .enumerate()
                .map(|(i, (name, keys))| KeyLine {
                    line: i + 1,
                    name: name.clone(),
                    value: names(keys),
                })
                .collect()
        };
        let problems = |lines: &[(String, Vec<Press>)]| -> (Keymap, Vec<String>) {
            let mut p = Vec::new();
            let k = Keymap::build(&to_lines(lines), &mut p);
            // Without the line number: the same problem before and after.
            let p = p
                .into_iter()
                .map(|s| s.split_once(": ").map_or(s.clone(), |(_, r)| r.to_owned()))
                .collect();
            (k, p)
        };
        let mut lines = self.lines.clone();
        for (name, keys) in changes {
            let default = default_of(name).map(Press::plain);
            let keys = keys.as_ref().filter(|k| default.is_none_or(|d| **k != [d]));
            match (lines.iter_mut().find(|l| &l.0 == name), keys) {
                (Some(l), Some(k)) => l.1 = k.clone(),
                (None, Some(k)) => lines.push((name.clone(), k.clone())),
                (_, None) => lines.retain(|l| &l.0 != name),
            }
        }
        let (_, before) = problems(&self.lines);
        let (map, after) = problems(&lines);
        match after.into_iter().find(|p| !before.contains(p)) {
            Some(p) => Err(p),
            None => Ok(map),
        }
    }

    /// Both keymaps send every key to the same action.
    pub fn same(&self, other: &Keymap) -> bool {
        self.norm() == other.norm()
    }

    fn norm(&self) -> Vec<String> {
        let mut v = Vec::new();
        for (g, m) in [("f", &self.files), ("s", &self.storage)] {
            v.extend(
                m.to_default
                    .iter()
                    .map(|(p, d)| format!("{g} {} {d}", p.name())),
            );
            v.extend(m.moved.iter().map(|d| format!("{g} moved {d}")));
        }
        v.extend(
            self.lines
                .iter()
                .map(|(n, k)| format!("line {n} = {}", names(k))),
        );
        v.sort();
        v
    }
}

/// The first line (in file order) whose key is also another action's key
/// in group `g`, and the message for it.
fn first_clash(g: Group, wanted: &[(usize, &str, Vec<Press>)]) -> Option<(usize, String)> {
    let acts = actions(g);
    // Every key of every action of the group, as it would be.
    let mut owners: Vec<(Press, &str, usize)> = Vec::new();
    for a in acts {
        match wanted.iter().find(|w| w.1 == a.0) {
            Some((line, _, keys)) => owners.extend(keys.iter().map(|k| (*k, a.0, *line))),
            None => owners.push((Press::plain(a.1), a.0, 0)),
        }
    }
    let mut lines: Vec<&(usize, &str, Vec<Press>)> = wanted
        .iter()
        .filter(|w| acts.iter().any(|a| a.0 == w.1))
        .collect();
    lines.sort_by_key(|w| std::cmp::Reverse(w.0));
    for (line, name, keys) in lines {
        for k in keys {
            if let Some(other) = owners.iter().find(|o| o.0 == *k && o.1 != *name) {
                let what = acts.iter().find(|a| a.0 == other.1).map_or("", |a| a.2);
                return Some((
                    *line,
                    format!(
                        "line {line}: key.{name} = {}: {} is already {what} (key.{})",
                        k.name(),
                        k.name(),
                        other.1
                    ),
                ));
            }
        }
    }
    None
}

#[cfg(not(test))]
static CURRENT: std::sync::RwLock<Option<Keymap>> = std::sync::RwLock::new(None);

#[cfg(test)]
thread_local! {
    static CURRENT_TEST: std::cell::RefCell<Option<Keymap>> = const { std::cell::RefCell::new(None) };
}

pub fn set_current(k: Keymap) {
    #[cfg(not(test))]
    {
        *CURRENT.write().unwrap_or_else(|e| e.into_inner()) = Some(k);
    }
    #[cfg(test)]
    CURRENT_TEST.with(|c| *c.borrow_mut() = Some(k));
}

/// Run `f` with the keymap in use (the defaults when none was set).
pub fn with<T>(f: impl FnOnce(&Keymap) -> T) -> T {
    #[cfg(not(test))]
    {
        let k = CURRENT.read().unwrap_or_else(|e| e.into_inner());
        match k.as_ref() {
            Some(k) => f(k),
            None => f(&Keymap::default()),
        }
    }
    #[cfg(test)]
    CURRENT_TEST.with(|c| match c.borrow().as_ref() {
        Some(k) => f(k),
        None => f(&Keymap::default()),
    })
}

/// [`Keymap::show`] with the keymap in use.
pub fn show(g: Group, label: &str) -> String {
    with(|k| k.show(g, label))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[(&str, &str)]) -> Vec<KeyLine> {
        text.iter()
            .enumerate()
            .map(|(i, (n, v))| KeyLine {
                line: i + 1,
                name: (*n).to_owned(),
                value: (*v).to_owned(),
            })
            .collect()
    }

    fn build(text: &[(&str, &str)]) -> (Keymap, Vec<String>) {
        let mut p = Vec::new();
        (Keymap::build(&lines(text), &mut p), p)
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    #[test]
    fn deleting_for_good_takes_only_a_key_hard_to_press_by_accident() {
        for ok in ["X", "C-x", "A-d", "F8", "Ä"] {
            let (k, p) = build(&[("delete", ok)]);
            assert!(p.is_empty(), "{ok}: {p:?}");
            assert_eq!(k.keys_named("delete"), vec![Press::parse(ok).unwrap()]);
        }
        for weak in ["x", "!", "Space", "-", "ä"] {
            for name in ["delete", "empty-trash"] {
                let (k, p) = build(&[(name, weak)]);
                assert_eq!(p.len(), 1, "{name} = {weak}");
                assert!(p[0].ends_with(STRONG), "{p:?}");
                assert_eq!(k, Keymap::default());
            }
        }
        // The Keys screen says the same, and so does a swap.
        let k = Keymap::default();
        assert!(
            matches!(k.propose("delete", Press::plain('z')), Proposal::Refused(s) if s.ends_with(STRONG))
        );
        // A swap that would give delete a weak key is refused whole.
        let swap = match k.propose("invert", Press::plain('D')) {
            Proposal::Clash { swap, owner, .. } => {
                assert_eq!(owner, "delete");
                swap
            }
            other => panic!("{other:?}"),
        };
        assert!(k.with_changes(&swap).unwrap_err().ends_with(STRONG));
    }

    #[test]
    fn changes_are_checked_whole_and_the_default_key_removes_the_line() {
        let (k, p) = build(&[("trash", "z")]);
        assert!(p.is_empty());
        // A free key.
        let set = match k.propose("undo", Press::plain('w')) {
            Proposal::Set(c) => c,
            other => panic!("{other:?}"),
        };
        let k2 = k.with_changes(&set).unwrap();
        assert_eq!(k2.translate(Group::Files, key('w')), Some(key('u')));
        assert_eq!(
            k2.translate(Group::Files, key('z')),
            Some(key('d')),
            "trash kept"
        );
        assert_eq!(k2.keys_named("undo"), vec![Press::plain('w')]);
        // The same key again, a key of the action itself.
        assert!(matches!(
            k2.propose("undo", Press::plain('w')),
            Proposal::Refused(_)
        ));
        // Taken: z is the trash's now; the swap gives the trash undo's key.
        match k2.propose("undo", Press::plain('z')) {
            Proposal::Clash {
                owner, label, swap, ..
            } => {
                assert_eq!((owner, label), ("trash", "Move to the trash"));
                let k3 = k2.with_changes(&swap).unwrap();
                assert_eq!(k3.translate(Group::Files, key('z')), Some(key('u')));
                assert_eq!(k3.translate(Group::Files, key('w')), Some(key('d')));
            }
            other => panic!("{other:?}"),
        }
        // Taken by an action that keeps its default key.
        assert!(matches!(
            k.propose("undo", Press::plain('i')),
            Proposal::Clash {
                owner: "invert",
                ..
            }
        ));
        // A dead key (trash moved away from d) is free.
        assert!(matches!(
            k.propose("undo", Press::plain('d')),
            Proposal::Set(_)
        ));
        // Back to the default: the line goes, also when written as the key.
        let back = k
            .with_changes(&[("trash".to_owned(), Some(vec![Press::plain('d')]))])
            .unwrap();
        assert!(back.same(&Keymap::default()) && back.lines.is_empty());
        let back = k.with_changes(&[("trash".to_owned(), None)]).unwrap();
        assert!(back.same(&Keymap::default()));
        // Giving a moved action its default back where another took it.
        let (k, _) = build(&[("trash", "z"), ("undo", "d")]);
        let err = k.with_changes(&[("trash".to_owned(), None)]).unwrap_err();
        assert!(
            err.contains("key.undo = d: d is already Move to the trash"),
            "{err}"
        );
        // A problem that was there before (a clash in Storage only) does
        // not block other changes.
        let (k, p) = build(&[("trash", "x")]);
        assert_eq!(p.len(), 1);
        assert!(
            k.with_changes(&[("undo".to_owned(), Some(vec![Press::plain('w')]))])
                .is_ok()
        );
        let edit = KeyEdit {
            changes: vec![
                ("trash".to_owned(), Some(vec![Press::plain('x')])),
                ("undo".to_owned(), None),
            ],
            all: false,
        };
        assert_eq!(edit.summary(), "key.trash = x; key.undo back to u");
        assert_eq!(
            KeyEdit {
                changes: Vec::new(),
                all: true
            }
            .summary(),
            "every key back to its default"
        );
        assert_eq!(
            all_actions().len(),
            FILES.len() + 6,
            "show-in-files, clean-up, duplicates, largest, rescan, growth"
        );
    }

    #[test]
    fn keys_are_read_and_named_back() {
        for (text, name) in [
            ("x", "x"),
            ("D", "D"),
            (" Space ", "Space"),
            ("C-x", "C-x"),
            ("A-d", "A-d"),
            ("F5", "F5"),
            ("C-F2", "C-F2"),
            ("-", "-"),
        ] {
            assert_eq!(Press::parse(text).unwrap().name(), name, "{text}");
        }
        for bad in [
            "", "xy", "F0", "F13", "Enter", "Esc", "C-", "#", "C-c", "\t",
        ] {
            assert!(Press::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn without_key_lines_every_key_is_left_as_it_is() {
        let k = Keymap::default();
        let mut all: Vec<KeyEvent> = (' '..='~').map(key).collect();
        all.extend(
            [
                KeyCode::Up,
                KeyCode::Enter,
                KeyCode::Esc,
                KeyCode::Tab,
                KeyCode::F(3),
            ]
            .map(|c| KeyEvent::new(c, KeyModifiers::NONE)),
        );
        all.push(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        all.push(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::SHIFT));
        for g in [Group::Files, Group::Storage] {
            for e in &all {
                assert_eq!(k.translate(g, *e), Some(*e), "{e:?}");
            }
            assert_eq!(k.show(g, "c  m"), "c  m");
        }
        // Every default key is unique in its group, and none is fixed.
        for g in [Group::Files, Group::Storage] {
            let acts = actions(g);
            for (i, a) in acts.iter().enumerate() {
                assert!(
                    acts[i + 1..].iter().all(|b| b.1 != a.1 && b.0 != a.0),
                    "{a:?}"
                );
                assert!(!a.1.is_ascii_digit(), "{a:?}");
            }
        }
    }

    #[test]
    fn a_moved_action_answers_its_new_keys_and_its_old_key_does_nothing() {
        let (k, p) = build(&[("trash", "z, C-t"), ("down", "C-n")]);
        assert!(p.is_empty(), "{p:?}");
        for g in [Group::Files, Group::Storage] {
            assert_eq!(k.translate(g, key('d')), None, "the old key");
            let ctrl_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
            assert_eq!(k.translate(g, ctrl_d), None, "the old key with Ctrl");
            let d = Some(key('d'));
            assert_eq!(
                k.translate(g, KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL)),
                d
            );
            // Down keeps no j, and the arrows never change.
            let n = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL);
            assert_eq!(k.translate(g, n), Some(key('j')));
            assert_eq!(k.translate(g, key('j')), None);
            let arrow = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
            assert_eq!(k.translate(g, arrow), Some(arrow));
            assert_eq!(k.show(g, "c  d"), "c  z");
            assert_eq!(k.show(g, "↑↓  j k"), "↑↓  C-n k");
        }
        // x is clean-up in Storage: there the trash keeps d, Files gets x.
        let (k, p) = build(&[("trash", "x")]);
        assert_eq!(p.len(), 1);
        assert!(
            p[0].ends_with(
                "x is already Clean-up suggestions (key.clean-up) in Storage; trash keeps d there"
            ),
            "{p:?}"
        );
        assert_eq!(k.translate(Group::Files, key('x')), Some(key('d')));
        assert_eq!(k.translate(Group::Files, key('d')), None);
        assert_eq!(k.translate(Group::Storage, key('x')), Some(key('x')));
        assert_eq!(k.translate(Group::Storage, key('d')), Some(key('d')));
        // A name only Files has: its clash is just refused.
        let (_, p) = build(&[("paste", "i")]);
        assert!(p[0].ends_with("(key.invert)"), "{p:?}");
    }

    #[test]
    fn clashes_and_bad_lines_are_refused_and_keep_the_default() {
        let (k, p) = build(&[
            ("trash", "i"),
            ("nope", "z"),
            ("undo", "1"),
            ("rename", "Enter"),
            ("open", ""),
        ]);
        assert_eq!(p.len(), 5, "{p:?}");
        assert!(p[0].starts_with("line 2: unknown action 'key.nope'"));
        assert!(p[1].contains("1 to 9"));
        assert!(p[2].contains("'Enter' is not a key"));
        assert!(
            p[3].contains("no key") || p[3].contains("is not a key"),
            "{p:?}"
        );
        assert!(
            p[4].contains("i is already Invert the marks (key.invert)"),
            "{p:?}"
        );
        assert_eq!(k, Keymap::default());
        // Moving the other action first frees its key: no clash.
        let (k, p) = build(&[("trash", "i"), ("invert", "z")]);
        assert!(p.is_empty(), "{p:?}");
        assert_eq!(k.translate(Group::Files, key('i')), Some(key('d')));
        assert_eq!(k.translate(Group::Files, key('z')), Some(key('i')));
        // Two lines want one key: the later one is refused.
        let (k, p) = build(&[("trash", "z"), ("undo", "z")]);
        assert_eq!(p.len(), 1);
        assert!(p[0].starts_with("line 2: key.undo = z"), "{p:?}");
        assert_eq!(k.translate(Group::Files, key('z')), Some(key('d')));
        assert_eq!(k.translate(Group::Files, key('u')), Some(key('u')));
        // The same action twice: the later line wins.
        let (k, p) = build(&[("trash", "z"), ("trash", "w")]);
        assert!(p.is_empty());
        assert_eq!(k.translate(Group::Files, key('w')), Some(key('d')));
        assert_eq!(k.translate(Group::Files, key('z')), Some(key('z')));
    }
}
