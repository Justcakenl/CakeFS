//! The Keys screen (Settings, last row): every action with its keys.
//! `Enter`, then a key: that key for the action. A key another action has
//! is never taken silently: the screen asks `s` to swap the two. `Back-
//! space` gives the action its default key back; the last row resets
//! every key after `y`. The app checks and saves each change
//! ([`crate::core::keys::Keymap::with_changes`], `key.*` lines).

use crossterm::event::{KeyCode, KeyEvent};

use crate::core::keys::{self, Change, KeyEdit, Press, Proposal};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    List,
    /// Waiting for the new key of the selected action.
    Capture,
    /// The key pressed is another action's: `s` swaps.
    Swap {
        key: Press,
        label: &'static str,
        old: String,
        swap: Vec<Change>,
    },
    /// "Reset all keys": waiting for `y`.
    Reset,
}

/// What a key on the Keys screen asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Shown differently (or not: `false`).
    Redraw(bool),
    /// Back to the Settings rows.
    Close,
    /// Check and save this.
    Save(KeyEdit),
    /// Show this message.
    Say(String),
    /// Not a key of this screen (`q`, `?`, `Tab`).
    Pass,
}

pub struct KeysView {
    pub selected: usize,
    /// First shown row (kept by the drawing code).
    pub offset: usize,
    /// Rows per page (set by the drawing code).
    pub page: usize,
    pub state: State,
    actions: Vec<(&'static str, &'static str)>,
}

impl Default for KeysView {
    fn default() -> KeysView {
        KeysView {
            selected: 0,
            offset: 0,
            page: 10,
            state: State::List,
            actions: keys::all_actions(),
        }
    }
}

impl KeysView {
    /// Rows: every action, then "Reset all keys".
    pub fn len(&self) -> usize {
        self.actions.len() + 1
    }

    /// The action of the selected row (`None`: the reset row).
    pub fn action(&self) -> Option<(&'static str, &'static str)> {
        self.actions.get(self.selected).copied()
    }

    /// What the action does, its keys, and `(default)` or `(changed)`.
    pub fn line(&self, i: usize) -> (String, String, String) {
        let Some(&(name, label)) = self.actions.get(i) else {
            let changed = keys::with(|k| k.lines.len());
            let note = match changed {
                0 => "every key is the default".to_owned(),
                n => format!("{n} changed: all back to the defaults (asks)"),
            };
            return ("Reset all keys".to_owned(), String::new(), note);
        };
        let (shown, changed) = keys::with(|k| (keys::names(&k.keys_named(name)), k.changed(name)));
        let note = if changed { "(changed)" } else { "(default)" };
        (label.to_owned(), shown, format!("{note} key.{name}"))
    }

    /// The question or hint of the moment, for the line under the rows.
    pub fn prompt(&self) -> Option<String> {
        let label = self.action().map_or("", |a| a.1);
        match &self.state {
            State::List => None,
            State::Capture => Some(format!("Press the new key for {label} · Esc cancels")),
            State::Swap {
                key,
                label: other,
                old,
                ..
            } => Some(format!(
                "{} is already {other} · s swap ({other} gets {old}) · Esc cancels",
                key.name()
            )),
            State::Reset => {
                Some("Reset every key to its default? y resets · Esc cancels".to_owned())
            }
        }
    }

    fn move_by(&mut self, delta: isize) -> bool {
        let before = self.selected;
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.len() - 1);
        self.selected != before
    }

    pub fn key(&mut self, key: KeyEvent) -> Outcome {
        match std::mem::replace(&mut self.state, State::List) {
            State::List => self.list_key(key),
            State::Capture => {
                let Some((name, _)) = self.action() else {
                    return Outcome::Redraw(true);
                };
                if key.code == KeyCode::Esc {
                    return Outcome::Redraw(true);
                }
                let Some(p) = Press::of(&key) else {
                    return Outcome::Say(
                        "Arrows, Enter, Esc, Tab and Backspace keep their meaning: \
                         press a letter, C-x, A-x or F1-F12."
                            .to_owned(),
                    );
                };
                match keys::with(|k| k.propose(name, p)) {
                    Proposal::Set(changes) => Outcome::Save(KeyEdit {
                        changes,
                        all: false,
                    }),
                    Proposal::Clash {
                        key, label, swap, ..
                    } => {
                        let old = keys::with(|k| keys::names(&k.keys_named(name)));
                        self.state = State::Swap {
                            key,
                            label,
                            old,
                            swap,
                        };
                        Outcome::Redraw(true)
                    }
                    Proposal::Refused(why) => Outcome::Say(format!("Not changed: {why}.")),
                }
            }
            State::Swap { swap, .. } => match key.code {
                KeyCode::Char('s') if key.modifiers.is_empty() => Outcome::Save(KeyEdit {
                    changes: swap,
                    all: false,
                }),
                _ => Outcome::Say("Not changed.".to_owned()),
            },
            State::Reset => match key.code {
                KeyCode::Char('y') if key.modifiers.is_empty() => Outcome::Save(KeyEdit {
                    changes: Vec::new(),
                    all: true,
                }),
                _ => Outcome::Say("Not changed.".to_owned()),
            },
        }
    }

    fn list_key(&mut self, key: KeyEvent) -> Outcome {
        let page = self.page.max(1) as isize;
        let moved = match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::PageDown => self.move_by(page),
            KeyCode::Home | KeyCode::Char('g') => self.move_by(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.move_by(isize::MAX / 2),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l' | ' ') => {
                self.state = match self.action() {
                    Some(_) => State::Capture,
                    None => State::Reset,
                };
                true
            }
            KeyCode::Backspace | KeyCode::Delete => {
                let Some((name, label)) = self.action() else {
                    return Outcome::Redraw(false);
                };
                if !keys::with(|k| k.changed(name)) {
                    return Outcome::Say(format!("{label} has its default key already."));
                }
                return Outcome::Save(KeyEdit {
                    changes: vec![(name.to_owned(), None)],
                    all: false,
                });
            }
            KeyCode::Esc | KeyCode::Left | KeyCode::Char('h' | ',') => return Outcome::Close,
            KeyCode::Char('q' | '?') | KeyCode::Tab => return Outcome::Pass,
            _ => false,
        };
        Outcome::Redraw(moved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::keys::Keymap;
    use crossterm::event::KeyModifiers;

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn code(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn at(v: &mut KeysView, name: &str) {
        v.selected = v.actions.iter().position(|a| a.0 == name).unwrap();
    }

    #[test]
    fn a_free_key_is_saved_a_taken_one_asks_to_swap_and_esc_keeps_all() {
        keys::set_current(Keymap::default());
        let mut v = KeysView::default();
        assert_eq!(v.line(0).2, "(default) key.quit");
        assert_eq!(v.line(v.len() - 1).0, "Reset all keys");
        at(&mut v, "trash");
        assert_eq!(v.line(v.selected).1, "d");
        // Enter, then a free key: saved as is.
        assert_eq!(v.key(code(KeyCode::Enter)), Outcome::Redraw(true));
        assert_eq!(
            v.prompt().unwrap(),
            "Press the new key for Move to the trash · Esc cancels"
        );
        let ctrl_t = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        let save = |changes: Vec<Change>| {
            Outcome::Save(KeyEdit {
                changes,
                all: false,
            })
        };
        let t = Press::parse("C-t").unwrap();
        assert_eq!(
            v.key(ctrl_t),
            save(vec![("trash".to_owned(), Some(vec![t]))])
        );
        assert_eq!(v.state, State::List);
        // A taken key: the question, then `s` swaps the two.
        v.key(code(KeyCode::Enter));
        assert_eq!(v.key(key('i')), Outcome::Redraw(true));
        assert_eq!(
            v.prompt().unwrap(),
            "i is already Invert the marks · s swap (Invert the marks gets d) · Esc cancels"
        );
        let i = Press::plain('i');
        let d = Press::plain('d');
        assert_eq!(
            v.key(key('s')),
            save(vec![
                ("trash".to_owned(), Some(vec![i])),
                ("invert".to_owned(), Some(vec![d])),
            ])
        );
        // Esc (or any other key) at the question: nothing.
        v.key(code(KeyCode::Enter));
        v.key(key('i'));
        assert_eq!(
            v.key(code(KeyCode::Esc)),
            Outcome::Say("Not changed.".to_owned())
        );
        v.key(code(KeyCode::Enter));
        assert_eq!(v.key(code(KeyCode::Esc)), Outcome::Redraw(true));
        assert_eq!(v.state, State::List);
        // Fixed keys and refusals say why.
        v.key(code(KeyCode::Enter));
        assert!(matches!(v.key(code(KeyCode::Up)), Outcome::Say(s) if s.starts_with("Arrows")));
        v.key(code(KeyCode::Enter));
        assert_eq!(
            v.key(key('3')),
            Outcome::Say("Not changed: 1 to 9 open the home folders.".to_owned())
        );
        at(&mut v, "delete");
        v.key(code(KeyCode::Enter));
        assert!(matches!(v.key(key('z')), Outcome::Say(s) if s.contains("capital letter")));
        v.key(code(KeyCode::Enter));
        let z = Press::plain('Z');
        assert_eq!(
            v.key(key('Z')),
            save(vec![("delete".to_owned(), Some(vec![z]))])
        );
        // Backspace: only a changed action goes back.
        assert!(
            matches!(v.key(code(KeyCode::Backspace)), Outcome::Say(s) if s.ends_with("default key already."))
        );
        // The last row resets everything, after `y` only.
        v.key(key('G'));
        v.key(code(KeyCode::Enter));
        assert!(v.prompt().unwrap().contains("y resets"));
        assert_eq!(v.key(key('n')), Outcome::Say("Not changed.".to_owned()));
        v.key(code(KeyCode::Enter));
        assert_eq!(
            v.key(key('y')),
            Outcome::Save(KeyEdit {
                changes: Vec::new(),
                all: true
            })
        );
        assert_eq!(v.key(code(KeyCode::Esc)), Outcome::Close);
        assert_eq!(v.key(key('q')), Outcome::Pass);
    }

    #[test]
    fn a_changed_action_shows_its_keys_and_backspace_asks_for_its_default() {
        let mut p = Vec::new();
        let lines = [keys::KeyLine {
            line: 1,
            name: "trash".to_owned(),
            value: "x, C-t".to_owned(),
        }];
        keys::set_current(Keymap::build(&lines, &mut p));
        let mut v = KeysView::default();
        at(&mut v, "trash");
        assert_eq!(v.line(v.selected).1, "x, C-t");
        assert_eq!(v.line(v.selected).2, "(changed) key.trash");
        assert_eq!(
            v.key(code(KeyCode::Backspace)),
            Outcome::Save(KeyEdit {
                changes: vec![("trash".to_owned(), None)],
                all: false
            })
        );
        assert!(v.line(v.len() - 1).2.starts_with("1 changed"));
        keys::set_current(Keymap::default());
    }
}
