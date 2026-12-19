//! Confirmation, folder picker and clean-up dialogs.

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Style, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Padding, Paragraph, Wrap},
};

use crate::core::log::Action;
use crate::core::theme;
use crate::files::rename_many::Preview;
use crate::storage::actions::{Confirm, Conflict, Dialog, Picker, confirm_word};
use crate::storage::dupes::{Dupes, Row};
use crate::storage::largest::Largest;
use crate::storage::suggest::{Fix, Size, Suggest};
use crate::ui::*;
/// The properties of one entry: one `label  value` line each.
fn props_dialog(p: &crate::files::props::Props) -> DialogParts {
    use crate::files::props::mode_text;
    let row = |label: &str, value: String| {
        Line::from(vec![
            Span::styled(format!("{label:<10}"), dim()),
            Span::raw(value),
        ])
    };
    let mut lines = vec![
        Line::from(p.name.clone()).bold(),
        row("Where", p.place.clone()),
    ];
    let keys = if p.is_dir && !p.measuring() {
        vec![("S", "measure size"), ("Esc", "close")]
    } else {
        vec![("Esc", "close")]
    };
    if let Some(e) = &p.error {
        lines.push(row("Problem", e.clone()));
        return (
            "Properties".to_owned(),
            Tone::Warn,
            lines,
            vec![("Esc", "close")],
        );
    }
    lines.push(row("Type", p.kind.to_owned()));
    let size = if p.is_dir {
        match &p.measure {
            None => "not measured: press S".to_owned(),
            Some(m) => {
                let errors = m.progress.errors.load(std::sync::atomic::Ordering::Relaxed);
                let unread = if errors > 0 {
                    format!(" ({} could not be read)", group(errors))
                } else {
                    String::new()
                };
                match &m.result {
                    None => {
                        let items = m.progress.items.load(std::sync::atomic::Ordering::Relaxed);
                        let bytes = m.progress.bytes.load(std::sync::atomic::Ordering::Relaxed);
                        format!(
                            "measuring… {} so far in {} items (Esc stops)",
                            format_size(bytes),
                            group(items)
                        )
                    }
                    Some(Ok((bytes, items))) => format!(
                        "{} in {}{unread}",
                        format_size(*bytes),
                        count(*items, "item", "items")
                    ),
                    Some(Err(e)) => format!("cannot measure: {e}"),
                }
            }
        }
    } else {
        format!("{} ({} bytes)", format_size(p.size), group(p.size))
    };
    lines.push(row("Size", size));
    lines.push(row("Rights", mode_text(p.mode)));
    lines.push(row("Owner", p.owner.clone()));
    lines.push(row("Group", p.group.clone()));
    for (label, time) in &p.times {
        lines.push(row(label, time.clone()));
    }
    if let Some(t) = &p.target {
        lines.push(row("Link to", format!("{t} (not followed)")));
    }
    ("Properties".to_owned(), Tone::Info, lines, keys)
}

/// The question before `P` changes the config file.
fn pin_dialog(dir: &std::path::Path, on: bool, file: &std::path::Path) -> DialogParts {
    let shown = |p: &std::path::Path| display_name(p.as_os_str().as_encoded_bytes());
    let mut lines = vec![
        Line::from(shown(dir)).bold(),
        Line::from(if on {
            format!("Adds a line `pin = …` to {}.", shown(file))
        } else {
            format!("Removes its `pin` line from {}.", shown(file))
        }),
    ];
    if on && !file.exists() {
        lines.push(Line::from(
            "That file does not exist yet: it is created now (only you can read it).",
        ));
    }
    let title = if on {
        "Pin this folder"
    } else {
        "Unpin this folder"
    };
    (
        title.to_owned(),
        Tone::Info,
        lines,
        vec![("y", "yes"), ("Esc", "cancel")],
    )
}

/// Confirmation, chooser or notice, centered on top of everything.
/// Draws the dialog; returns where its key hints are (for a click).
pub(crate) fn draw_dialog(
    frame: &mut Frame,
    area: Rect,
    d: &Dialog,
    dry_run: bool,
) -> Vec<crate::files::BarHit> {
    let width = 80.min(area.width);
    // Room around the text when the screen has it.
    let roomy = area.height >= 20 && area.width >= 60;
    let side = if roomy { 2 } else { 1 };
    let inner = usize::from(width.saturating_sub(2 + 2 * side)).max(1);
    let (title, tone, mut lines, keys): DialogParts = match d {
        Dialog::Notice { title, lines } => (
            title.clone(),
            Tone::Warn,
            lines
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let line = Line::from(display_name(l.as_bytes()));
                    if i == 0 { line.bold() } else { line }
                })
                .collect(),
            vec![("any key", "close")],
        ),
        Dialog::Pin { dir, on, file } => pin_dialog(dir, *on, file),
        Dialog::Props(p) => props_dialog(p),
        Dialog::Strays(paths) => {
            let shown = |p: &std::path::PathBuf| display_name(p.as_os_str().as_encoded_bytes());
            let n = paths.len();
            let mut lines = vec![
                Line::from(format!(
                    "{} in the trash {} no item: another program or a crash left {} behind.",
                    count(n as u64, "info file", "info files"),
                    if n == 1 { "has" } else { "have" },
                    if n == 1 { "it" } else { "them" },
                )),
                Line::from("Only these small files go; no item is touched."),
            ];
            lines.extend(
                paths
                    .iter()
                    .take(5)
                    .map(|p| Line::from(format!("  {}", shown(p)))),
            );
            if n > 5 {
                lines.push(Line::from(format!("  … and {} more", group(n as u64 - 5))));
            }
            (
                "Remove info files without an item".to_owned(),
                Tone::Warn,
                lines,
                vec![("y", "remove"), ("Esc", "cancel")],
            )
        }
        Dialog::Terminal { dir, program, .. } => (
            "Open a terminal here".to_owned(),
            Tone::Info,
            vec![
                Line::from(display_name(dir.as_os_str().as_encoded_bytes())).bold(),
                Line::from("Starts this program there, without arguments:"),
                Line::from(display_name(program.as_os_str().as_encoded_bytes())).bold(),
            ],
            vec![("y", "start"), ("Esc", "cancel")],
        ),
        Dialog::Picker(p) => picker_dialog(p, area, inner),
        Dialog::Conflict(c) => conflict_dialog(c, inner),
        Dialog::Suggest(s) => suggest_dialog(s, area, inner),
        Dialog::Dupes(d) => dupes_dialog(d, area, inner),
        Dialog::Largest(l) => largest_dialog(l, area, inner),
        Dialog::Growth(g) => growth_dialog(g, area, inner),
        Dialog::Renames(p) => renames_dialog(p, area, inner),
        Dialog::Confirm(c) => confirm_dialog(c, inner),
    };
    if dry_run {
        lines.push(Line::from(Span::styled(
            "DRY-RUN: nothing changes on disk.",
            fg(Role::Warn).bold(),
        )));
    }
    lines.push(Line::from(""));
    // The keys get their own bottom row: always visible, even when the
    // text above has to be cut on a tiny terminal.
    let footer_spans = hints(&keys, inner, true);
    let footer = Line::from(footer_spans.clone());

    // Long lines (paths with a reason) wrap; count the wrapped rows.
    let rows: usize = lines
        .iter()
        .map(|l| {
            let w = l.width().max(1);
            w.div_ceil(inner) + usize::from(w > inner)
        })
        .sum();
    let height = (rows as u16).saturating_add(3 + u16::from(roomy));
    let rect = centered(area, width, height);
    let color = tone.color();
    let title = if tone == Tone::Danger {
        Span::styled(format!(" {} ", title.to_uppercase()), theme::badge(color))
    } else {
        Span::styled(format!(" {title} "), theme::badge(color))
    };
    let block = Block::bordered()
        .border_type(if tone == Tone::Danger {
            BorderType::Double
        } else {
            BorderType::Rounded
        })
        .border_style(Style::new().fg(color))
        .title(title)
        .padding(Padding::new(side, side, u16::from(roomy), 0));
    let inside = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let [text, keys_row] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(inside);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), text);
    frame.render_widget(footer, keys_row);
    if keys_row.height == 0 {
        return Vec::new();
    }
    hint_hits(&keys, &footer_spans, keys_row.x, keys_row.y)
}

pub(crate) fn confirm_dialog(c: &Confirm, width: usize) -> DialogParts {
    let (title, tone) = match c.action {
        Action::Trash => ("Move to the trash", Tone::Trash),
        Action::Delete => ("Delete permanently", Tone::Danger),
        Action::Move => ("Move", Tone::Info),
        Action::Copy => ("Copy", Tone::Info),
        Action::Restore => ("Restore from the trash", Tone::Info),
        Action::Empty => ("Delete from the trash for good", Tone::Danger),
    };
    let title = match (c.action, c.targets.first()) {
        (Action::Move, Some(t)) if c.dest.is_none() && t.to_dir.is_some() => "Undo: move back",
        _ => title,
    };
    let size = if c.size_known {
        Span::styled(format_size(c.total), size_style(c.total).bold())
    } else {
        Span::styled("folder sizes not measured", dim())
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                count(c.targets.len() as u64, "item", "items"),
                Style::new().bold(),
            ),
            Span::styled(" · ", dim()),
            size,
        ]),
        Line::from(""),
    ];
    for t in c.targets.iter().take(6) {
        lines.push(path_line("• ", &t.path, width, Style::new()));
    }
    if c.targets.len() > 6 {
        lines.push(Line::from(Span::styled(
            format!("  ... and {} more", c.targets.len() - 6),
            dim(),
        )));
    }
    if !c.stays.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("Stays ({}, at least one copy of each):", c.stays.len()),
            fg(Role::Ok),
        )));
        for p in c.stays.iter().take(3) {
            lines.push(path_line("  ", p, width, dim()));
        }
        if c.stays.len() > 3 {
            lines.push(Line::from(Span::styled(
                format!("  ... and {} more", c.stays.len() - 3),
                dim(),
            )));
        }
    }
    if !c.refused.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("Refused ({}), stays:", c.refused.len()),
            fg(Role::Danger),
        )));
        for r in c.refused.iter().take(3) {
            lines.push(Line::from(format!("  {}", display_name(r.as_bytes()))));
        }
    }
    // Undo: every item goes back to its own folder, under its own name
    // (or the "keep both" name): show where the first one goes.
    let back = c.targets.first().and_then(|t| {
        let name = t.name.as_deref().or(t.path.file_name())?;
        Some(t.to_dir.as_ref()?.join(name))
    });
    let renamed: Vec<_> = c.targets.iter().filter_map(|t| t.name.as_ref()).collect();
    if let (None, Some(first)) = (&back, renamed.first()) {
        let n = renamed.len() as u64;
        lines.push(Line::from(Span::styled(
            format!(
                "{} {} a new name (kept both), like '{}'.",
                count(n, "item", "items"),
                if n == 1 { "gets" } else { "get" },
                display_name(first.as_encoded_bytes())
            ),
            dim(),
        )));
    }
    if c.dest.is_none()
        && let Some(to) = &back
    {
        let one = c.targets.len() == 1;
        lines.push(path_line(
            if one { "back to " } else { "back, like " },
            to,
            width,
            accent(),
        ));
    }
    if let Some(dest) = &c.dest {
        lines.push(path_line("to ", dest, width, accent()));
        if c.other_disk && c.action == Action::Move {
            lines.push(Line::from(Span::styled(
                "Other disk: copy and verify first, only then remove the original.",
                dim(),
            )));
        } else if c.other_disk {
            lines.push(Line::from(Span::styled(
                "Copied, then verified byte for byte.",
                dim(),
            )));
        }
    }
    let keys = match (c.action, c.step) {
        (Action::Move, _) => vec![("y", "move"), ("Esc", "cancel")],
        (Action::Copy, _) => vec![("y", "copy"), ("Esc", "cancel")],
        (Action::Restore, _) => vec![("y", "restore"), ("Esc", "cancel")],
        (Action::Trash, _) => vec![("y", "to the trash"), ("Esc", "cancel")],
        (Action::Delete | Action::Empty, 1) => {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                "This can NOT be undone.",
                fg(Role::Danger).bold(),
            )));
            vec![("y", "continue"), ("Esc", "cancel")]
        }
        (Action::Delete | Action::Empty, _) => {
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::raw("Type "),
                Span::styled(
                    confirm_word(c.action).unwrap_or_default(),
                    fg(Role::Danger).bold(),
                ),
                Span::raw(if c.size_known {
                    format!(" and Enter to delete {} for good:", format_size(c.total))
                } else {
                    format!(
                        " and Enter to delete {} for good:",
                        count(c.targets.len() as u64, "item", "items")
                    )
                }),
            ]));
            lines.push(Line::from(vec![
                Span::styled("› ", fg(Role::Danger).bold()),
                Span::styled(display_name(c.typed.as_bytes()), Style::new().bold()),
                Span::styled("▏", fg(Role::Danger)),
            ]));
            vec![("Enter", "delete"), ("Esc", "cancel")]
        }
    };
    (title.to_owned(), tone, lines, keys)
}

/// Names that already exist in the destination: the three choices.
pub(crate) fn conflict_dialog(c: &Conflict, width: usize) -> DialogParts {
    let n = c.clashes.len();
    let mut lines = vec![
        Line::from(Span::styled(
            format!(
                "{} already {} in the destination:",
                count(n as u64, "name", "names"),
                if n == 1 { "exists" } else { "exist" }
            ),
            Style::new().bold(),
        )),
        Line::from(""),
    ];
    for &i in c.clashes.iter().take(6) {
        lines.push(path_line(
            "• ",
            &c.confirm.targets[i].path,
            width,
            Style::new(),
        ));
    }
    if n > 6 {
        lines.push(Line::from(Span::styled(
            format!("  ... and {} more", n - 6),
            dim(),
        )));
    }
    if let Some(dest) = &c.confirm.dest {
        lines.push(path_line("in ", dest, width, accent()));
    }
    lines.push(Line::from(Span::styled(
        "Nothing is ever overwritten. Skip them, or keep both with a new name like 'name (2).txt'.",
        dim(),
    )));
    let keys = vec![("s", "skip these"), ("k", "keep both"), ("Esc", "cancel")];
    ("Name already exists".to_owned(), Tone::Warn, lines, keys)
}

pub(crate) fn picker_dialog(p: &Picker, area: Rect, width: usize) -> DialogParts {
    let what = if p.confirm.action == Action::Move {
        "Move"
    } else {
        "Copy"
    };
    let mut lines = vec![Line::from(vec![
        Span::raw("Where to? "),
        Span::styled(
            count(p.confirm.targets.len() as u64, "item", "items"),
            Style::new().bold(),
        ),
        Span::styled(" · ", dim()),
        Span::styled(format_size(p.confirm.total), Style::new().bold()),
    ])];
    let rows: Vec<(String, String)> = match &p.dir {
        None => {
            lines.push(Line::from(Span::styled("Places", dim())));
            p.places
                .iter()
                .map(|(label, path)| (format!("▸ {label:<16} "), path.display().to_string()))
                .collect()
        }
        Some(dir) => {
            lines.push(path_line("in ", dir, width, accent()));
            std::iter::once(("✓ Put it here".to_owned(), String::new()))
                .chain(
                    p.entries
                        .iter()
                        .map(|e| (format!("▸ {}/", display_name(e.as_bytes())), String::new())),
                )
                .collect()
        }
    };
    // Only the visible window of a long folder list.
    let room = usize::from(area.height.saturating_sub(10)).clamp(3, 20);
    let first = p.selected.saturating_sub(room - 1);
    for (i, (head, tail)) in rows.iter().enumerate().skip(first).take(room) {
        let head = fit(head, width);
        let rest = width.saturating_sub(Span::raw(head.as_str()).width());
        let mut spans = vec![Span::raw(head)];
        if !tail.is_empty() && rest > 4 {
            spans.push(Span::styled(
                clip_left(tail, rest as u16).trim_start().to_owned(),
                dim(),
            ));
        }
        let line = padded(spans, width);
        lines.push(if i == p.selected {
            line.patch_style(theme::highlight().bold())
        } else {
            line
        });
    }
    let keys = vec![
        ("Enter", "open/choose"),
        ("←", "up"),
        ("Tab", "places"),
        ("Esc", "cancel"),
    ];
    (
        format!("{what}: choose a destination"),
        Tone::Info,
        lines,
        keys,
    )
}

/// The largest files of the scan: size, name and the folder it is in
/// (below the scanned folder).
pub(crate) fn largest_dialog(l: &Largest, area: Rect, width: usize) -> DialogParts {
    let root = display_name(&l.root);
    let mut lines = vec![
        Line::from(Span::styled(
            format!("The {} largest files below {root}", l.rows.len()),
            dim(),
        )),
        Line::from(""),
    ];
    if l.rows.is_empty() {
        lines.push(Line::from("No files found."));
    }
    let room = usize::from(area.height.saturating_sub(10)).clamp(3, 20);
    let first = l.selected.saturating_sub(room - 1);
    for (i, row) in l.rows.iter().enumerate().skip(first).take(room) {
        let path = display_name(&row.path);
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
        // Below the scanned folder (a root of `/` stays whole).
        let folder = folder
            .strip_prefix(root.trim_end_matches('/'))
            .unwrap_or(folder);
        let folder = if folder.is_empty() { "/" } else { folder };
        let name_w = (width.saturating_sub(13) * 2 / 5).max(8);
        // Padded by display width (a wide character takes two cells).
        let name = fit(name, name_w);
        let name = format!(
            "{name}{}",
            " ".repeat(name_w.saturating_sub(Span::raw(name.as_str()).width()))
        );
        let spans = vec![
            Span::styled(
                format!("{:>11} ", format_size(row.size)),
                size_style(row.size),
            ),
            Span::raw(format!("{name} ")),
            Span::styled(
                clip_left(folder, width.saturating_sub(13 + name_w).max(8) as u16)
                    .trim_start()
                    .to_owned(),
                dim(),
            ),
        ];
        let line = padded(spans, width);
        lines.push(if i == l.selected {
            line.patch_style(theme::highlight().bold())
        } else {
            line
        });
    }
    if let Some(note) = &l.note {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(format!("✓ {note}"), fg(Role::Ok))));
    }
    let keys = vec![("Enter", "show it"), ("y", "copy path"), ("Esc", "close")];
    ("Largest files".to_owned(), Tone::Info, lines, keys)
}

/// Where the scan grew since an earlier scan: per folder the bytes more,
/// biggest first; `←`/`→` pick the earlier scan.
pub(crate) fn growth_dialog(
    g: &crate::storage::history::Growth,
    area: Rect,
    width: usize,
) -> DialogParts {
    let mut lines = Vec::new();
    let mut keys = vec![("Esc", "close")];
    if g.running() {
        lines.push(Line::from(Span::styled(
            "Comparing with earlier scans…",
            dim(),
        )));
    } else if let Some(c) = g.shown() {
        let now = crate::files::ui::now_secs();
        let change = if c.after >= c.before {
            format!("+{}", format_size(c.after - c.before))
        } else {
            format!("-{}", format_size(c.before - c.after))
        };
        lines.push(Line::from(vec![
            Span::raw(format!(
                "Since the scan of {} ",
                crate::files::ui::date(c.when as i64, now)
            )),
            Span::styled(format!("({} of {})", g.at + 1, g.compared.len()), dim()),
        ]));
        lines.push(Line::from(Span::styled(
            format!(
                "{} -> {}  ({change})",
                format_size(c.before),
                format_size(c.after)
            ),
            dim(),
        )));
        lines.push(Line::from(""));
        if c.rows.is_empty() {
            lines.push(Line::from("No folder grew."));
        }
        let room = usize::from(area.height.saturating_sub(12)).clamp(3, 20);
        let first = g.selected.saturating_sub(room - 1);
        for (i, r) in c.rows.iter().enumerate().skip(first).take(room) {
            let mut spans = vec![Span::styled(
                format!("{:>12} ", format!("+{}", format_size(r.growth))),
                size_style(r.growth),
            )];
            let tag = if r.new { "  new" } else { "" };
            spans.push(Span::raw(
                clip_left(
                    &display_name(&r.path),
                    width.saturating_sub(13 + tag.len()).max(8) as u16,
                )
                .trim_start()
                .to_owned(),
            ));
            spans.push(Span::styled(tag, fg(Role::Ok)));
            let line = padded(spans, width);
            lines.push(if i == g.selected {
                line.patch_style(theme::highlight().bold())
            } else {
                line
            });
        }
        keys = vec![
            ("Enter", "show it"),
            ("← →", "older / newer"),
            ("Esc", "close"),
        ];
    } else if g.note.is_none() {
        lines.push(Line::from("No earlier scan of this folder yet."));
        lines.push(Line::from(Span::styled(
            "The next scan of it is compared with this one.",
            dim(),
        )));
    }
    if let Some(note) = &g.note {
        lines.push(Line::from(Span::styled(note.clone(), fg(Role::Warn))));
    }
    ("Growth".to_owned(), Tone::Info, lines, keys)
}

pub(crate) fn suggest_dialog(s: &Suggest, area: Rect, width: usize) -> DialogParts {
    let mut lines = vec![
        Line::from(Span::styled(
            "Typical space hogs. This program never runs anything itself.",
            dim(),
        )),
        Line::from(""),
    ];
    if s.items.is_empty() {
        lines.push(Line::from("Nothing found to clean up."));
    }
    let room = usize::from(area.height.saturating_sub(12)).clamp(3, 16);
    let first = s.selected.saturating_sub(room - 1);
    for (i, it) in s.items.iter().enumerate().skip(first).take(room) {
        let (size, style) = match it.size {
            Size::Measuring => ("measuring...".to_owned(), dim()),
            Size::NoAccess => ("no access".to_owned(), dim()),
            Size::Known(b, false) => (format_size(b), size_style(b)),
            Size::Known(b, true) => (format!("≥ {}", format_size(b)), size_style(b)),
        };
        let path = display_name(it.path.as_os_str().as_encoded_bytes());
        let label = format!("  {:<20} ", it.label);
        let head_w = 12 + label.chars().count();
        let spans = vec![
            Span::styled(format!("{size:>12}"), style),
            Span::raw(label),
            Span::styled(
                clip_left(&path, width.saturating_sub(head_w).max(8) as u16)
                    .trim_start()
                    .to_owned(),
                dim(),
            ),
        ];
        let line = padded(spans, width);
        lines.push(if i == s.selected {
            line.patch_style(theme::highlight().bold())
        } else {
            line
        });
    }
    lines.push(Line::from(""));
    let mut keys = vec![("Enter", "go there")];
    if let Some(it) = s.selected_item() {
        match &it.fix {
            Fix::Trash => {
                lines.push(Line::from(vec![
                    Span::raw("Clean up: Enter, then "),
                    cap("d"),
                    Span::raw(" to the trash (asks first)"),
                ]));
                keys.push(("y", "copy path"));
            }
            Fix::Command(c) => {
                lines.push(Line::from(vec![
                    Span::raw("Clean up with: "),
                    Span::styled(c.clone(), accent()),
                ]));
                lines.push(Line::from(Span::styled(
                    "Copy the command and paste it into a terminal yourself.",
                    dim(),
                )));
                keys.push(("y", "copy command"));
            }
        }
    }
    if let Some(note) = &s.note {
        lines.push(Line::from(Span::styled(format!("✓ {note}"), fg(Role::Ok))));
    }
    keys.push(("Esc", "close"));
    ("Clean-up suggestions".to_owned(), Tone::Info, lines, keys)
}

/// What a comparison is doing, or what it found.
fn dupes_status(d: &Dupes) -> String {
    use std::sync::atomic::Ordering::Relaxed;
    let c = &d.counts;
    let mut text = if d.running() {
        match c.stage.load(Relaxed) {
            0 => format!("Listing files… {}", group(c.files.load(Relaxed))),
            1 => format!("Reading sizes… {} files", group(c.files.load(Relaxed))),
            _ => format!(
                "Comparing… {}/{} files, {}/{}",
                group(c.read.load(Relaxed)),
                group(c.to_read.load(Relaxed)),
                format_size(c.bytes_read.load(Relaxed)),
                format_size(c.bytes_total.load(Relaxed)),
            ),
        }
    } else if d.groups.is_empty() {
        format!("No duplicate files ({:.1} s)", d.elapsed().as_secs_f64())
    } else {
        let extra: u64 = d
            .groups
            .iter()
            .map(crate::storage::dupes::Group::extra)
            .sum();
        format!(
            "{} · {} extra · {:.1} s",
            count(d.groups.len() as u64, "group", "groups"),
            format_size(extra),
            d.elapsed().as_secs_f64()
        )
    };
    for (n, what) in [
        (c.unreadable.load(Relaxed), "not readable"),
        (c.changed.load(Relaxed), "changed while reading"),
    ] {
        if n > 0 {
            text.push_str(&format!(" · {} {what}", group(n)));
        }
    }
    text
}

/// The preview of renaming many items: every old -> new name, refused
/// lines with their reason; `y` only when none is refused.
pub(crate) fn renames_dialog(p: &Preview, area: Rect, width: usize) -> DialogParts {
    let dir = display_name(p.batch.dir.as_os_str().as_encoded_bytes());
    let unchanged = p.lines.len() - p.changes;
    let head = if p.refused > 0 {
        Span::styled(
            format!(
                "{} of {} cannot be renamed: nothing can be. Esc changes the text.",
                group(p.refused as u64),
                group(p.changes as u64)
            ),
            fg(Role::Danger).bold(),
        )
    } else if p.changes == 0 {
        Span::styled(
            format!(
                "No name contains '{}': nothing to rename.",
                display_name(p.batch.find.as_bytes())
            ),
            fg(Role::Warn).bold(),
        )
    } else {
        let mut t = format!(
            "{} get a new name",
            count(p.changes as u64, "item", "items")
        );
        if unchanged > 0 {
            t.push_str(&format!(" · {} as they are", group(unchanged as u64)));
        }
        Span::styled(t, accent().bold())
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled("In ", dim()),
            Span::raw(
                clip_left(&dir, width.saturating_sub(3).max(8) as u16)
                    .trim_start()
                    .to_owned(),
            ),
        ]),
        Line::from(head),
        Line::from(""),
    ];
    let room = usize::from(area.height.saturating_sub(12)).clamp(3, 20);
    let first = p.selected.saturating_sub(room - 1);
    for (i, l) in p.lines.iter().enumerate().skip(first).take(room) {
        let old = display_name(&l.old);
        let (text, style) = match (&l.new, &l.why) {
            (None, _) => (format!("{old} (stays)"), dim()),
            (Some(new), None) => (format!("{old} → {}", display_name(new)), Style::new()),
            (Some(new), Some(why)) => (
                format!("{old} → {}: {why}", display_name(new)),
                fg(Role::Danger),
            ),
        };
        let line = padded(vec![Span::styled(fit(&text, width), style)], width);
        lines.push(if i == p.selected {
            line.patch_style(theme::highlight().bold())
        } else {
            line
        });
    }
    let keys = if p.ready() {
        vec![("y", "rename"), ("j k", "scroll"), ("Esc", "back")]
    } else {
        vec![("j k", "scroll"), ("Esc", "back to the text")]
    };
    ("Rename many".to_owned(), Tone::Info, lines, keys)
}

pub(crate) fn dupes_dialog(d: &Dupes, area: Rect, width: usize) -> DialogParts {
    let mut lines = vec![
        Line::from(Span::styled(
            "Same content, byte for byte (SHA-256). Hard links do not count.",
            dim(),
        )),
        Line::from(vec![
            Span::styled("In ", dim()),
            Span::raw(
                clip_left(
                    &display_name(d.base.as_os_str().as_encoded_bytes()),
                    width.saturating_sub(3).max(8) as u16,
                )
                .trim_start()
                .to_owned(),
            ),
        ]),
        Line::from(dupes_status(d)),
        Line::from(""),
    ];
    let room = usize::from(area.height.saturating_sub(14)).clamp(3, 20);
    let first = d.selected.saturating_sub(room - 1);
    for (i, row) in d.rows.iter().enumerate().skip(first).take(room) {
        let line = match *row {
            Row::Head(g) => {
                let g = &d.groups[g];
                Line::from(Span::styled(
                    format!(
                        "{} × {} · {} extra",
                        g.files.len(),
                        format_size(g.size),
                        format_size(g.extra())
                    ),
                    accent().bold(),
                ))
            }
            Row::File(g, f) => {
                let file = &d.groups[g].files[f];
                let (mark, style) = if d.marks.contains(&file.node) {
                    ("  ● ", fg(Role::Mark).bold())
                } else {
                    ("    ", Style::new())
                };
                let path = display_name(file.path.as_os_str().as_encoded_bytes());
                let room = width.saturating_sub(4).max(8) as u16;
                let spans = vec![
                    Span::styled(mark, style),
                    Span::raw(clip_left(&path, room).trim_start().to_owned()),
                ];
                let line = padded(spans, width);
                if i == d.selected {
                    line.patch_style(theme::highlight().bold())
                } else {
                    line
                }
            }
        };
        lines.push(line);
    }
    let (n, bytes) = d.marked();
    if n > 0 {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!(
                "{} marked · {} to free",
                count(n as u64, "file", "files"),
                format_size(bytes)
            ),
            fg(Role::Mark).bold(),
        )));
    }
    if let Some(note) = &d.note {
        lines.push(Line::from(Span::styled(note.clone(), fg(Role::Warn))));
    }
    let keys = if d.running() {
        vec![("Esc", "stop")]
    } else if d.groups.is_empty() {
        vec![("Esc", "close")]
    } else {
        vec![
            ("Space", "mark"),
            ("d", "trash marked"),
            ("Enter", "show"),
            ("y", "copy path"),
            ("Esc", "close"),
        ]
    };
    ("Duplicate files".to_owned(), Tone::Info, lines, keys)
}
