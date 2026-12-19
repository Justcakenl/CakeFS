//! The right-click menu of Files. Every line is a key of Files: choosing
//! it sends exactly that key to the row clicked (the same function, so the
//! same question, path check, dry run and log). The menu itself never
//! confirms anything, never deletes for good and never starts a program.

use ratatui::layout::Rect;

/// What a line does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Send this key to Files (the row clicked is selected).
    Key(char),
    /// `Enter` on the row clicked.
    Enter,
    /// `t` for the folder shown (the empty space: never a selected row).
    TerminalHere,
    /// `I` for the folder shown.
    FolderProps,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: &'static str,
    /// The key shown beside it (the same thing on the keyboard).
    pub key: &'static str,
    pub act: Act,
    /// False: drawn dim and never chosen.
    pub on: bool,
}

const fn item(label: &'static str, key: &'static str, act: Act) -> Item {
    Item {
        label,
        key,
        act,
        on: true,
    }
}

/// The list the click was in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    /// A folder (the normal list).
    #[default]
    Folder,
    Trash,
    Recents,
    Find,
    Pinned,
}

/// What is known about the click.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    pub place: Place,
    /// The row clicked is a folder.
    pub dir: bool,
    pub clipboard: bool,
    pub hidden_shown: bool,
    /// Marked items (the actions of the keys act on them).
    pub marked: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu {
    /// The cell clicked.
    pub at: (u16, u16),
    pub items: Vec<Item>,
    pub selected: usize,
    /// Marked items, shown in the frame.
    pub marked: usize,
    /// Where it was drawn last (for clicks on its lines).
    pub drawn: Rect,
}

impl Menu {
    /// The menu of a row (selected by the right click).
    pub fn for_row(at: (u16, u16), f: Facts) -> Menu {
        let items = match f.place {
            Place::Trash => vec![item("Restore", "R", Act::Key('R'))],
            Place::Recents => vec![
                item("Show in folder", "Enter", Act::Enter),
                item("Open", "o", Act::Key('o')),
                item("Copy path", "y", Act::Key('y')),
            ],
            Place::Find => vec![
                item("Show in folder", "Enter", Act::Enter),
                item("Open", "o", Act::Key('o')),
                item("Copy", "C", Act::Key('C')),
                item("Cut", "M", Act::Key('M')),
            ],
            Place::Pinned => vec![
                item("Open", "Enter", Act::Enter),
                item("Unpin", "P", Act::Key('P')),
            ],
            Place::Folder => {
                let mut v = vec![item("Open", "Enter", Act::Enter)];
                if f.dir {
                    v.push(item("Open terminal here", "t", Act::Key('t')));
                }
                v.extend([
                    item("Copy", "C", Act::Key('C')),
                    item("Cut", "M", Act::Key('M')),
                    item("Rename", "r", Act::Key('r')),
                    item("Move to trash", "d", Act::Key('d')),
                ]);
                if f.dir {
                    v.push(item("Pin", "P", Act::Key('P')));
                }
                v.extend([
                    item("Mark", "Space", Act::Key(' ')),
                    item("Properties", "I", Act::Key('I')),
                ]);
                v
            }
        };
        Menu::new(at, items, f.marked)
    }

    /// The menu of the empty space below the rows of a folder.
    pub fn for_folder(at: (u16, u16), f: Facts) -> Menu {
        let mut paste = item("Paste", "v", Act::Key('v'));
        paste.on = f.clipboard;
        let hidden = if f.hidden_shown {
            "Hide hidden files"
        } else {
            "Show hidden files"
        };
        let items = vec![
            item("New folder", "n", Act::Key('n')),
            item("New file", "N", Act::Key('N')),
            paste,
            item("Open terminal here", "t", Act::TerminalHere),
            item(hidden, ".", Act::Key('.')),
            item("Properties", "I", Act::FolderProps),
        ];
        Menu::new(at, items, 0)
    }

    fn new(at: (u16, u16), items: Vec<Item>, marked: usize) -> Menu {
        let selected = items.iter().position(|i| i.on).unwrap_or(0);
        Menu {
            at,
            items,
            selected,
            marked,
            drawn: Rect::default(),
        }
    }

    /// The next line that can be chosen (`delta` 1 down, -1 up; wraps).
    pub fn step(&mut self, delta: isize) {
        let n = self.items.len() as isize;
        let mut i = self.selected as isize;
        for _ in 0..n {
            i = (i + delta).rem_euclid(n);
            if self.items[i as usize].on {
                self.selected = i as usize;
                return;
            }
        }
    }

    /// The frame title: how many marked items the actions act on.
    pub fn title(&self) -> Option<String> {
        (self.marked > 0).then(|| format!(" {} marked ", crate::ui::group(self.marked as u64)))
    }

    /// Cells: label, gap and key, margins and frame (and room for the title).
    pub fn size(&self) -> (u16, u16) {
        let label = self
            .items
            .iter()
            .map(|i| i.label.chars().count())
            .max()
            .unwrap_or(0);
        let key = self
            .items
            .iter()
            .map(|i| {
                crate::core::keys::show(crate::core::keys::Group::Files, i.key)
                    .chars()
                    .count()
            })
            .max()
            .unwrap_or(0);
        let title = self.title().map_or(0, |t| t.chars().count() + 2);
        let w = (label + key + 7).max(title);
        (w as u16, self.items.len() as u16 + 2)
    }

    /// The menu's box in `room`: right of and below the click, else moved
    /// left / up so it stays whole (cut only when `room` is smaller).
    pub fn rect(&self, room: Rect) -> Rect {
        let (w, h) = self.size();
        let (w, h) = (w.min(room.width), h.min(room.height));
        let right = room.x + room.width;
        let bottom = room.y + room.height;
        let x = if self.at.0 + 1 + w <= right {
            self.at.0 + 1
        } else {
            right.saturating_sub(w).max(room.x)
        };
        let y = if self.at.1 + h <= bottom {
            self.at.1.max(room.y)
        } else {
            bottom.saturating_sub(h).max(room.y)
        };
        Rect::new(x, y, w, h)
    }

    /// The line at cell `x`, `y` of the box drawn last (not its frame).
    pub fn line_at(&self, x: u16, y: u16) -> Option<usize> {
        let r = self.drawn;
        let inside = x > r.x && x + 1 < r.x + r.width && y > r.y && y + 1 < r.y + r.height;
        inside.then(|| usize::from(y - r.y - 1))
    }

    /// The cell is on the box drawn last (frame included).
    pub fn covers(&self, x: u16, y: u16) -> bool {
        let r = self.drawn;
        x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder_row() -> Menu {
        Menu::for_row(
            (0, 0),
            Facts {
                dir: true,
                ..Facts::default()
            },
        )
    }

    #[test]
    fn the_menu_stays_in_its_room_at_every_edge() {
        let room = Rect::new(0, 1, 80, 22);
        let m = folder_row();
        let (w, h) = m.size();
        for at in [
            (0, 1),
            (79, 1),
            (0, 22),
            (79, 22),
            (40, 12),
            (79 - w / 2, 22 - h / 2),
            (79, 0),
        ] {
            let r = Menu { at, ..m.clone() }.rect(room);
            assert!(r.x >= room.x && r.y >= room.y, "{at:?} {r:?}");
            assert!(r.x + r.width <= 80 && r.y + r.height <= 23, "{at:?} {r:?}");
            assert_eq!((r.width, r.height), (w, h), "{at:?}");
        }
        // Room on the right and below: right of and below the click.
        assert_eq!(
            Menu {
                at: (10, 3),
                ..m.clone()
            }
            .rect(room),
            Rect::new(11, 3, w, h)
        );
        // A room smaller than the menu: cut, never outside.
        let tiny = Rect::new(0, 0, 12, 5);
        assert_eq!(Menu { at: (11, 4), ..m }.rect(tiny), tiny);
    }

    #[test]
    fn lines_follow_what_is_clicked_and_dim_lines_are_skipped() {
        let file = Menu::for_row((0, 0), Facts::default());
        let labels: Vec<_> = file.items.iter().map(|i| i.label).collect();
        assert!(!labels.contains(&"Pin") && !labels.contains(&"Open terminal here"));
        let dir: Vec<_> = folder_row().items.iter().map(|i| i.label).collect();
        assert!(dir.contains(&"Pin") && dir.contains(&"Open terminal here"));
        let trash = Menu::for_row(
            (0, 0),
            Facts {
                place: Place::Trash,
                ..Facts::default()
            },
        );
        assert_eq!(
            trash.items.iter().map(|i| i.label).collect::<Vec<_>>(),
            ["Restore"]
        );
        // Never a permanent delete, nowhere.
        for place in [
            Place::Folder,
            Place::Trash,
            Place::Recents,
            Place::Find,
            Place::Pinned,
        ] {
            for dir in [false, true] {
                let m = Menu::for_row(
                    (0, 0),
                    Facts {
                        place,
                        dir,
                        ..Facts::default()
                    },
                );
                for i in &m.items {
                    assert!(
                        !matches!(i.act, Act::Key('D' | 'E')),
                        "{place:?} {}",
                        i.label
                    );
                }
            }
        }
        let mut empty = Menu::for_folder((0, 0), Facts::default());
        assert!(!empty.items[2].on, "no paste without a clipboard");
        empty.selected = 1;
        empty.step(1);
        assert_eq!(empty.items[empty.selected].label, "Open terminal here");
        empty.step(-1);
        assert_eq!(empty.items[empty.selected].label, "New file");
        let full = Menu::for_folder(
            (0, 0),
            Facts {
                clipboard: true,
                ..Facts::default()
            },
        );
        assert!(full.items[2].on);
        // Marked items: said in the frame, and it fits.
        let m = Menu::for_row(
            (0, 0),
            Facts {
                marked: 12_345,
                ..Facts::default()
            },
        );
        assert_eq!(m.title().as_deref(), Some(" 12,345 marked "));
        assert!(usize::from(m.size().0) >= " 12,345 marked ".len() + 2);
    }

    #[test]
    fn clicks_find_the_line_under_them() {
        let mut m = folder_row();
        m.drawn = Rect::new(10, 5, 20, 11);
        assert_eq!(m.line_at(11, 6), Some(0));
        assert_eq!(m.line_at(28, 14), Some(8));
        assert_eq!(m.line_at(10, 6), None, "the frame");
        assert_eq!(m.line_at(11, 5), None, "the frame");
        assert!(m.covers(10, 5) && !m.covers(30, 5) && !m.covers(9, 6));
    }
}
