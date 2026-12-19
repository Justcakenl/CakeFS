//! Disk overview: one card per mounted disk.

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Style, Stylize},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::app::DiskList;
use crate::core::mounts::Disk;
use crate::core::theme;
use crate::ui::*;
/// Draws the disk list; returns where each disk is (for a click).
pub(crate) fn draw_disks(frame: &mut Frame, area: Rect, d: &DiskList) -> RowHits {
    if area.height == 0 {
        return RowHits::default();
    }
    let [header, _, list] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(area.height >= 8)),
        Constraint::Min(0),
    ])
    .areas(area);
    let w = usize::from(area.width);
    let (used, total) = d
        .disks
        .iter()
        .fold((0, 0), |(u, t), k| (u + k.used, t + k.total));
    let info = format!(
        "{} · {} of {} used ",
        count(d.disks.len() as u64, "disk", "disks"),
        format_size(used),
        format_size(total)
    );
    let mut top = vec![Span::styled(" Disks", accent())];
    let gap = w.saturating_sub(9 + info.chars().count());
    if gap > 0 {
        top.push(Span::raw(" ".repeat(gap)));
        top.push(Span::styled(info, dim()));
    }
    frame.render_widget(Line::from(top), header);
    if d.disks.is_empty() {
        frame.render_widget(Line::from(" No disks found.").italic(), list);
        return RowHits::default();
    }
    let rows = usize::from(list.height);
    let n = d.disks.len();
    let per = if rows >= n * 3 {
        3
    } else if rows >= n * 2 {
        2
    } else {
        1
    };
    let fit = (rows / per).max(1);
    let first = d.selected.saturating_sub(fit - 1);
    let mut lines = Vec::new();
    let mut hits = RowHits {
        area: list,
        rows: Vec::new(),
    };
    for (i, disk) in d.disks.iter().enumerate().skip(first).take(fit) {
        let selected = i == d.selected;
        let rows = if per == 1 {
            vec![disk_row(disk, w, selected)]
        } else {
            disk_card(disk, w, selected)
        };
        // The band only on the first line: the usage bar keeps its track.
        for (k, line) in rows.into_iter().enumerate() {
            if let Ok(y) = u16::try_from(lines.len()) {
                hits.rows.push((list.y + y, i));
            }
            lines.push(if selected && k == 0 {
                line.patch_style(theme::highlight())
            } else {
                line
            });
        }
        if per == 3 {
            lines.push(Line::from(""));
        }
    }
    hits.rows.retain(|r| r.0 < list.y + list.height);
    frame.render_widget(Paragraph::new(lines), list);
    hits
}

/// Two lines: name, mount point, file system; then a wide usage bar.
pub(crate) fn disk_card(disk: &Disk, w: usize, selected: bool) -> Vec<Line<'static>> {
    let pct = percent(disk.used, disk.total);
    let fs = format!("{} ", disk.fstype);
    let name = format!(" {:<14} ", clip(&disk.name, 14));
    let room = w.saturating_sub(1 + name.chars().count() + fs.chars().count());
    let mount = fit(&disk.mount_point.to_string_lossy(), room);
    let pad = room.saturating_sub(Span::raw(mount.as_str()).width());
    let first = padded(
        vec![
            edge(selected),
            Span::styled(name, Style::new().bold()),
            Span::styled(mount, accent()),
            Span::raw(" ".repeat(pad)),
            Span::styled(fs, dim()),
        ],
        w,
    );
    let numbers = format!(
        "{} used · {} free · {} total",
        format_size(disk.used),
        format_size(disk.free),
        format_size(disk.total)
    );
    let bar_w = w.saturating_sub(10 + numbers.chars().count()).clamp(0, 48);
    let mut second = vec![edge(selected), Span::raw(" ")];
    if bar_w >= 8 {
        second.push(bar(pct, bar_w, usage_color(pct)));
    }
    second.push(Span::styled(
        format!(" {pct:>3.0}%  "),
        Style::new().fg(usage_color(pct)).bold(),
    ));
    second.push(Span::styled(numbers, dim()));
    vec![first, padded(second, w)]
}

/// One line per disk when there is little room.
pub(crate) fn disk_row(disk: &Disk, w: usize, selected: bool) -> Line<'static> {
    let pct = percent(disk.used, disk.total);
    let mut spans = vec![
        edge(selected),
        Span::styled(
            format!("{:<12} ", clip(&disk.name, 12)),
            Style::new().bold(),
        ),
        Span::styled(
            format!("{:<16} ", clip(&disk.mount_point.to_string_lossy(), 16)),
            accent(),
        ),
    ];
    if w >= 70 {
        spans.push(bar(pct, 14, usage_color(pct)));
    }
    spans.push(Span::styled(
        format!(" {pct:>3.0}% "),
        Style::new().fg(usage_color(pct)),
    ));
    spans.push(Span::styled(
        format!(" {} / {}", format_size(disk.used), format_size(disk.total)),
        dim(),
    ));
    padded(spans, w)
}
