//! Full-screen key help.

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Padding, Paragraph},
};

use crate::core::keys::Group;
use crate::ui::*;
pub(crate) const NAV: HelpGroup = (
    "Navigate",
    &[
        ("↑↓  j k", "up / down"),
        ("→ Enter l", "open folder"),
        ("← Bksp h", "parent folder"),
        ("g  G", "top / bottom"),
        ("PgUp PgDn", "page up / down"),
    ],
);
pub(crate) const SORT: HelpGroup = (
    "Sort and search",
    &[
        ("s", "size/name/date/items"),
        ("S", "reverse order"),
        (".", "hidden on/off"),
        ("/", "search (Esc clears)"),
        ("r  F5", "scan this folder again"),
        ("n", "what grew since a scan"),
    ],
);
pub(crate) const ACT: HelpGroup = (
    "Actions",
    &[
        ("Space", "mark"),
        ("a  i", "all / invert"),
        ("d", "move to the trash"),
        ("D", "delete permanently"),
        ("m  c", "move / copy"),
        ("o", "open in file manager"),
        ("y", "copy path"),
        ("x  F  L", "clean-up, dupes, largest"),
    ],
);
pub(crate) const OTHER: HelpGroup = (
    "Other",
    &[
        ("Esc", "stop a running action"),
        ("q  Esc", "back / quit"),
        ("Ctrl+C", "quit right away"),
        ("?", "this help"),
        ("Tab", "Files / Storage view"),
        ("f", "show folder in Files"),
    ],
);

pub(crate) fn draw_help(frame: &mut Frame, area: Rect) {
    let legend = vec![
        Line::from(vec![
            Span::styled("▸", accent()),
            Span::raw(" folder  "),
            Span::styled("@", fg(Role::Link)),
            Span::raw(" symlink  "),
            Span::styled("!", fg(Role::Danger).bold()),
            Span::raw(" no access  "),
            Span::styled("●", fg(Role::Mark).bold()),
            Span::raw(" marked"),
        ]),
        Line::from(vec![
            Span::styled("»", fg(Role::Warn)),
            Span::raw(" other disk  "),
            Span::styled("H", dim()),
            Span::raw(" hard link (counted once)"),
        ]),
        Line::from(Span::styled("Press any key to close.", dim().italic())),
    ];
    let two = area.width >= 78;
    let (left, right) = if two {
        (
            help_lines_in(Group::Storage, &[NAV, SORT]),
            help_lines_in(Group::Storage, &[ACT, OTHER]),
        )
    } else {
        (
            help_lines_in(Group::Storage, &[NAV, SORT, ACT, OTHER]),
            Vec::new(),
        )
    };
    let body_h = left.len().max(right.len()) as u16;
    // A full screen of its own (nothing of the list shows through), with
    // the text centered in it.
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(Role::Border))
        .title(Span::styled(" Help ", accent()))
        .padding(Padding::horizontal(1));
    let outer = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    let width = if two { 74 } else { 44 };
    let inner = centered(outer, width, body_h + legend.len() as u16 + 1);
    // On a tiny terminal the keys come first; the legend only if it fits.
    let legend_h = if inner.height > body_h + legend.len() as u16 {
        legend.len() as u16
    } else {
        0
    };
    let [body, _, foot] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(u16::from(legend_h > 0)),
        Constraint::Length(legend_h),
    ])
    .areas(inner);
    if two {
        let [l, r] = Layout::horizontal([Constraint::Length(38), Constraint::Min(0)]).areas(body);
        frame.render_widget(Paragraph::new(left), l);
        frame.render_widget(Paragraph::new(right), r);
    } else {
        frame.render_widget(Paragraph::new(left), body);
    }
    frame.render_widget(Paragraph::new(legend), foot);
}
