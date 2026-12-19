//! Folder list of a scanned tree.

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::core::mounts::Disk;
use crate::core::theme;
use crate::files::file_kind;
use crate::storage::browser::{Browser, SortKey};
use crate::storage::tree::{Kind, Node, flag};
use crate::ui::icons;
use crate::ui::*;
/// Which optional columns fit in a list of `w` cells.
pub(crate) struct Cols {
    bar: usize,
    pct: bool,
    items: bool,
}

impl Cols {
    fn for_width(w: usize) -> Self {
        Cols {
            bar: match w {
                w if w >= 180 => 40,
                w if w >= 140 => 30,
                w if w >= 110 => 20,
                w if w >= 80 => 14,
                w if w >= 58 => 10,
                _ => 0,
            },
            pct: w >= 44,
            items: w >= 70,
        }
    }
}

/// Draws the folder list; returns where its rows are (for a click).
pub(crate) fn draw_browser(
    frame: &mut Frame,
    area: Rect,
    b: &mut Browser,
    disks: &[Disk],
) -> RowHits {
    if area.height == 0 {
        return RowHits::default();
    }
    let tall = area.height >= 8;
    let [header, sub, list] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(tall)),
        Constraint::Min(0),
    ])
    .areas(area);
    let rows = usize::from(list.height);
    b.scroll_to_cursor(rows);
    let tree = b.job.lock();
    let dir = *tree.node(b.dir);
    let w = usize::from(area.width);

    // Line 1: breadcrumb left, total right.
    let total = format!(
        " {} · {} ",
        format_size(dir.size),
        count(dir.items.into(), "item", "items")
    );
    let total_w = total.chars().count();
    let show_total = w >= total_w + 12;
    // Wide: the disk of the scanned folder, how full it is.
    let root: std::path::PathBuf =
        <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(tree.path(0)).into();
    let disk = disks
        .iter()
        .filter(|d| root.starts_with(&d.mount_point))
        .max_by_key(|d| d.mount_point.as_os_str().len());
    let mut usage = Vec::new();
    if let Some(d) = disk.filter(|d| d.used + d.free > 0)
        && w >= 110
        && crate::core::prefs::current().disk_bars
    {
        let pct = percent(d.used, d.used + d.free);
        usage = vec![Span::styled("disk ", dim())];
        usage.extend(line_bar(pct, 10, usage_color(pct)));
        usage.push(Span::styled(
            format!(" {:.0}% used · {} free  ", pct.floor(), format_size(d.free)),
            dim(),
        ));
    }
    let right_w = if show_total {
        total_w + spans_width(&usage)
    } else {
        0
    };
    let crumb_room = w.saturating_sub(right_w);
    let mut top = breadcrumb(&display_name(&tree.path(b.dir)), crumb_room);
    if show_total {
        let used = spans_width(&top);
        top.push(Span::raw(" ".repeat(crumb_room.saturating_sub(used))));
        top.extend(usage);
        top.push(Span::styled(total, Style::new().bold()));
    }
    frame.render_widget(Line::from(top), header);

    // Line 2: column labels left, sort/filter/position right (dim).
    let scrollbar = b.view.len() > rows && list.width > 4;
    let row_w = w - usize::from(scrollbar);
    let cols = Cols::for_width(row_w);
    if tall {
        let arrow = if descending(b.sort) != b.reverse {
            "↓"
        } else {
            "↑"
        };
        let mut info = format!("sort: {} {arrow}", b.sort.label());
        if !b.show_hidden {
            info.push_str(" · hidden off");
        }
        if !b.filter.is_empty() {
            info.push_str(&format!(
                " · filter \"{}\"",
                display_name(b.filter.as_bytes())
            ));
        }
        if !b.view.is_empty() {
            info.push_str(&format!(
                " · {}/{}",
                group(b.selected as u64 + 1),
                group(b.view.len() as u64)
            ));
        }
        info.push(' ');
        let labels = column_labels(&cols);
        let info_w = Span::raw(info.as_str()).width();
        let mut line = Vec::new();
        if labels.chars().count() + info_w + 2 <= w {
            line.push(Span::styled(labels.clone(), dim()));
            line.push(Span::raw(" ".repeat(w - labels.chars().count() - info_w)));
        } else {
            line.push(Span::raw(" ".repeat(w.saturating_sub(info_w))));
        }
        line.push(Span::styled(info, dim()));
        frame.render_widget(Line::from(line), sub);
    }

    // Rows: only the visible window.
    let end = (b.offset + rows).min(b.view.len());
    let mut lines: Vec<Line> = b.view[b.offset..end]
        .iter()
        .enumerate()
        .map(|(k, &i)| {
            entry_line(
                tree.node(i),
                tree.name(i),
                dir.size,
                &cols,
                row_w,
                b.marks.contains(&i),
                b.offset + k == b.selected,
            )
        })
        .collect();
    if b.view.is_empty() && rows > 0 {
        let (msg, style) = if dir.flags & flag::ERROR != 0 {
            (
                "No permission to read this folder.".to_owned(),
                fg(Role::Danger),
            )
        } else if !b.filter.is_empty() {
            (
                format!(
                    "Nothing found for \"{}\".",
                    display_name(b.filter.as_bytes())
                ),
                dim(),
            )
        } else if b.job.running() && dir.child_count == 0 {
            ("Still scanning...".to_owned(), dim())
        } else {
            ("This folder is empty.".to_owned(), dim())
        };
        lines.extend(std::iter::repeat_n(Line::from(""), rows / 3));
        lines.push(Line::from(Span::styled(msg, style.italic())).centered());
    }
    drop(tree);
    frame.render_widget(Paragraph::new(lines), list);
    if scrollbar {
        draw_scrollbar(frame, list, b.offset, b.view.len());
    }
    RowHits {
        area: list,
        rows: (b.offset..end)
            .enumerate()
            .map(|(k, i)| (list.y + k as u16, i))
            .collect(),
    }
}

pub(crate) fn column_labels(c: &Cols) -> String {
    let mut s = format!("{:>12}  ", "Size");
    if c.bar > 0 {
        s.push_str(&format!("{:<w$} ", "Share", w = c.bar));
    }
    if c.pct {
        s.push_str(if c.bar > 0 { "       " } else { "Share  " });
    }
    if c.items {
        s.push_str(&format!("{:>8} ", "Items"));
    }
    s.push_str("  Name");
    s
}

/// One list row: edge, mark, size, bar, percentage, items, icon, name.
/// Optional columns are dropped on narrow terminals; the row is padded to
/// `width` so the selection band fills it.
pub(crate) fn entry_line(
    n: &Node,
    name: &[u8],
    parent_size: u64,
    c: &Cols,
    width: usize,
    marked: bool,
    selected: bool,
) -> Line<'static> {
    let pct = percent(n.size, parent_size);
    let is_dir = n.kind == Kind::Dir;
    let mut spans = Vec::with_capacity(12);
    spans.push(edge(selected));
    spans.push(if marked {
        Span::styled("● ", fg(Role::Mark).bold())
    } else {
        Span::raw("  ")
    });
    spans.push(Span::styled(
        format!("{:>9}", format_size(n.size)),
        size_style(n.size),
    ));
    spans.push(Span::raw("  "));
    if c.bar > 0 {
        // Bigger is warmer, as the size beside it.
        let size = n.size;
        let color = match size {
            b if b >= 10 << 30 => Role::Danger,
            b if b >= 1 << 30 => Role::Warn,
            _ => Role::Accent,
        };
        spans.push(bar_plain(pct, c.bar, theme::role(color)));
        spans.push(Span::raw(" "));
    }
    if c.pct {
        spans.push(Span::styled(format!("{pct:>5.1}% "), dim()));
    }
    if c.items {
        let items = if is_dir {
            group(n.items.into())
        } else {
            String::new()
        };
        spans.push(Span::styled(format!("{items:>8} "), dim()));
    }
    let (icon, icon_style) = if n.flags & flag::ERROR != 0 {
        ("!", fg(Role::Danger).bold())
    } else if n.flags & flag::OTHER_FS != 0 {
        ("»", fg(Role::Warn))
    } else if n.flags & flag::HARDLINK_DUP != 0 {
        ("H", dim())
    } else {
        // The Nerd set: the icons of Files; else the marks Storage always had.
        let nerd = theme::Icons::current() == theme::Icons::Nerd;
        match n.kind {
            Kind::Dir if nerd => (icons::folder(name, false).trim_end(), fg(Role::Dir).bold()),
            Kind::Dir => ("▸", fg(Role::Dir).bold()),
            Kind::Symlink if nerd => (icons::link().trim_end(), fg(Role::Link)),
            Kind::Symlink => ("@", fg(Role::Link)),
            // Storage has always drawn devices, FIFOs and sockets like links.
            Kind::Other if nerd => (icons::special().trim_end(), fg(Role::Link)),
            Kind::Other => ("=", fg(Role::Link)),
            _ if nerd => (icons::file(file_kind::of(name, false)).trim_end(), dim()),
            _ => (" ", Style::new()),
        }
    };
    spans.push(Span::styled(icon, icon_style));
    spans.push(Span::raw(" "));
    let mut shown = display_name(name);
    if is_dir {
        shown.push('/');
    }
    let room = width.saturating_sub(spans_width(&spans));
    let style = if n.flags & flag::ERROR != 0 {
        fg(Role::Danger)
    } else if is_dir {
        Style::new().bold()
    } else {
        Style::new()
    };
    spans.push(Span::styled(fit(&shown, room), style));
    let line = padded(spans, width);
    if selected {
        line.patch_style(theme::highlight())
    } else {
        line
    }
}

/// Natural direction of each sort key (before `S` reverses it).
pub(crate) fn descending(key: SortKey) -> bool {
    key != SortKey::Name
}
