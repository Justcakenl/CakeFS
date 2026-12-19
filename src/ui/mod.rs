//! Drawing. Only the visible rows are turned into widgets.
//!
//! Colors are the terminal's own 16 palette colors (one accent, dim
//! secondary text), so the terminal theme is followed; `theme::apply` maps
//! them for the `light`/`mono` themes and turns everything into ASCII when
//! the locale is not UTF-8.

use std::time::Duration;

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::app::{App, Screen};
use crate::core::theme;
use crate::storage::ui::{
    browser::draw_browser, dialogs::draw_dialog, disks::draw_disks, help::draw_help,
    status::draw_status,
};

pub(crate) mod icons;
#[cfg(test)]
mod tests;

/// The one accent color (palette blue: follows the terminal theme).
pub(crate) use crate::core::theme::Role;
/// Below this many columns or rows nothing but a line saying so is drawn.
pub const MIN_W: u16 = 40;
pub const MIN_H: u16 = 10;

/// A terminal of `w` x `h` cells is too small to draw the views.
pub fn too_small(w: u16, h: u16) -> bool {
    w < MIN_W || h < MIN_H
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    // Nothing to click until this frame is done.
    app.clicks.valid = false;
    app.clicks.keys.clear();
    app.clicks.list = RowHits::default();
    if too_small(area.width, area.height) {
        let text = fit("Terminal too small", usize::from(area.width));
        let line = Rect {
            y: area.y + area.height / 2,
            height: 1,
            ..area
        };
        frame.render_widget(Paragraph::new(Line::from(text)).centered(), line);
        theme::apply(frame.buffer_mut());
        return;
    }
    if app.screen == Screen::Files
        && let Some(f) = app.files.as_mut()
    {
        let extra = crate::files::ui::Extra {
            help: app.help,
            job: app.running.as_ref(),
            dry_run: app.dry_run,
            dialog: app.dialog.is_some(),
        };
        crate::files::ui::draw(frame, area, f, &extra);
        if let Some(d) = &app.dialog {
            for cell in &mut frame.buffer_mut().content {
                cell.modifier.insert(Modifier::DIM);
            }
            app.clicks.keys = draw_dialog(frame, area, d, app.dry_run);
        }
        theme::apply(frame.buffer_mut());
        app.clicks.valid = true;
        return;
    }
    let [body, status] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(area);
    let list = match app.browser.as_mut() {
        Some(b) => draw_browser(frame, body, b, &app.disks.disks),
        None => draw_disks(frame, body, &app.disks),
    };
    app.clicks.list = list;
    app.clicks.keys = draw_status(frame, status, app);
    if app.help {
        draw_help(frame, body);
    }
    if let Some(d) = &app.dialog {
        // Everything behind a dialog steps back.
        for cell in &mut frame.buffer_mut().content {
            cell.modifier.insert(Modifier::DIM);
        }
        app.clicks.keys = draw_dialog(frame, area, d, app.dry_run);
    }
    theme::apply(frame.buffer_mut());
    app.clicks.valid = true;
}

// ---------------------------------------------------------------- styles

pub(crate) fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

pub(crate) fn accent() -> Style {
    fg(Role::Accent).bold()
}

/// Text in the color of role `r`.
pub(crate) fn fg(r: Role) -> Style {
    Style::new().fg(theme::role(r))
}

/// A key cap: ` d ` on a gray band.
pub(crate) fn cap(key: &str) -> Span<'static> {
    Span::styled(format!(" {key} "), theme::keycap().bold())
}

/// Key caps with a short label, as many whole pairs as fit in `width`
/// cells. With `keys_only`, keys whose label does not fit are still shown
/// alone (dialogs on tiny terminals); the status bar never does that.
pub(crate) fn hints(keys: &[(&str, &str)], width: usize, keys_only: bool) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut used = 0;
    for (key, label) in keys {
        let k = key.chars().count() + 2;
        let full = k + label.chars().count() + 3;
        if used + full <= width {
            spans.push(cap(key));
            spans.push(Span::raw(format!(" {label}  ")));
            used += full;
        } else if keys_only && used + k < width {
            // No room for the label: the key alone still tells what to press.
            spans.push(cap(key));
            spans.push(Span::raw(" "));
            used += k + 1;
        } else {
            break;
        }
    }
    spans
}

/// Where each hint drawn by [`hints`] (or [`hints_in`]) from `keys` is, on
/// line `y` from column `x`: a click on a hint stands for its key in
/// `keys` (the default one). The spaces after a label belong to no hint.
pub(crate) fn hint_hits(
    keys: &[(&str, &str)],
    spans: &[Span],
    x: u16,
    y: u16,
) -> Vec<crate::files::BarHit> {
    let mut out = Vec::new();
    let mut at = x;
    for (pair, (key, _)) in spans.chunks(2).zip(keys) {
        let cap = pair[0].width() as u16;
        let label = pair.get(1).map_or("", |s| s.content.as_ref());
        let shown = Span::raw(label.trim_end()).width() as u16;
        out.push(crate::files::BarHit {
            y,
            x: at..at + cap + shown,
            key: (*key).to_owned(),
        });
        at += cap + Span::raw(label).width() as u16;
    }
    out
}

/// The rows of a list as drawn (screen line -> row), for a click.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowHits {
    pub area: Rect,
    pub rows: Vec<(u16, usize)>,
}

impl RowHits {
    /// The row at column `x`, line `y`.
    pub fn at(&self, x: u16, y: u16) -> Option<usize> {
        let a = self.area;
        if x < a.x || x - a.x >= a.width {
            return None;
        }
        self.rows.iter().find(|r| r.0 == y).map(|r| r.1)
    }
}

pub(crate) fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// Bigger is warmer: red from 10 GiB, yellow from 1 GiB, dim below 1 MiB.
pub(crate) fn size_style(bytes: u64) -> Style {
    const MIB: u64 = 1 << 20;
    if !crate::core::prefs::current().size_colors {
        return Style::new();
    }
    match bytes {
        b if b >= 10 << 30 => fg(Role::Danger).bold(),
        b if b >= 1 << 30 => fg(Role::Warn).bold(),
        b if b >= 100 * MIB => Style::new().bold(),
        b if b >= MIB => Style::new(),
        _ => dim(),
    }
}

pub(crate) fn spinner(elapsed: Duration) -> &'static str {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    FRAMES[(elapsed.as_millis() / 100) as usize % FRAMES.len()]
}

pub(crate) fn edge(selected: bool) -> Span<'static> {
    if selected {
        Span::styled("┃", accent())
    } else {
        Span::raw(" ")
    }
}

/// Pad `spans` with spaces to `width` cells (so a highlight fills the row).
pub(crate) fn padded(mut spans: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let used = spans_width(&spans);
    if used < width {
        spans.push(Span::raw(" ".repeat(width - used)));
    }
    Line::from(spans)
}

/// `~ › projects › app` with the last part highlighted; leading parts are
/// replaced by `…` when it does not fit in `width` cells.
pub(crate) fn breadcrumb(path: &str, width: usize) -> Vec<Span<'static>> {
    let home = std::env::var("HOME").unwrap_or_default();
    let (first, rest) = match path.strip_prefix(home.as_str()) {
        Some(r) if home.len() > 1 && (r.is_empty() || r.starts_with('/')) => ("~", r),
        _ => ("/", path.strip_prefix('/').unwrap_or(path)),
    };
    let mut parts: Vec<&str> = std::iter::once(first)
        .chain(rest.split('/').filter(|p| !p.is_empty()))
        .collect();
    const SEP: &str = " › ";
    let total = |parts: &[&str], cut: bool| -> usize {
        1 + parts.iter().map(|p| Span::raw(*p).width()).sum::<usize>()
            + 3 * (parts.len() - 1)
            + if cut { 4 } else { 0 }
    };
    let mut cut = false;
    while parts.len() > 1 && total(&parts, cut) > width {
        parts.remove(0);
        cut = true;
    }
    let mut spans = vec![Span::raw(" ")];
    if cut {
        spans.push(Span::styled("…", dim()));
        spans.push(Span::styled(SEP, dim()));
    }
    let last = parts.len() - 1;
    for (i, p) in parts.iter().enumerate() {
        if i == last {
            let room = width.saturating_sub(spans_width(&spans));
            spans.push(Span::styled(fit(p, room), accent().bold()));
        } else {
            spans.push(Span::raw((*p).to_owned()));
            spans.push(Span::styled(SEP, dim()));
        }
    }
    spans
}

pub(crate) fn draw_scrollbar(frame: &mut Frame, area: Rect, offset: usize, len: usize) {
    let h = usize::from(area.height);
    if h == 0 || len <= h {
        return;
    }
    let thumb = (h * h / len).max(1);
    let pos = offset * (h - thumb) / (len - h).max(1);
    let lines: Vec<Line> = (0..h)
        .map(|y| {
            if (pos..pos + thumb).contains(&y) {
                Line::from(Span::styled("┃", accent()))
            } else {
                Line::from(Span::styled("│", dim()))
            }
        })
        .collect();
    let col = Rect {
        x: area.x + area.width - 1,
        width: 1,
        ..area
    };
    frame.render_widget(Paragraph::new(lines), col);
}

// ---------------------------------------------------------------- help

pub(crate) type HelpGroup = (&'static str, &'static [(&'static str, &'static str)]);

/// [`hints`] for the keys of a view: every key as the user bound it.
pub(crate) fn hints_in(
    g: crate::core::keys::Group,
    keys: &[(&str, &str)],
    width: usize,
    keys_only: bool,
) -> Vec<Span<'static>> {
    let shown: Vec<(String, &str)> = keys
        .iter()
        .map(|(k, v)| (crate::core::keys::show(g, k), *v))
        .collect();
    let refs: Vec<(&str, &str)> = shown.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    hints(&refs, width, keys_only)
}

/// [`help_lines`] with every key as the user bound it.
pub(crate) fn help_lines_in(
    g: crate::core::keys::Group,
    groups: &[HelpGroup],
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (i, (title, keys)) in groups.iter().enumerate() {
        if i > 0 {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(*title, accent())));
        for (k, v) in *keys {
            let k = crate::core::keys::show(g, k);
            lines.push(Line::from(vec![
                Span::styled(format!(" {k:<10} "), Style::new().bold()),
                Span::raw(*v),
            ]));
        }
    }
    lines
}

pub(crate) fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

// ---------------------------------------------------------------- dialogs

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Info,
    Warn,
    Trash,
    Danger,
}

impl Tone {
    pub(crate) fn color(self) -> Color {
        match self {
            Tone::Info => theme::role(Role::Accent),
            Tone::Warn | Tone::Trash => theme::role(Role::Warn),
            Tone::Danger => theme::role(Role::Danger),
        }
    }
}

pub(crate) type DialogParts = (
    String,
    Tone,
    Vec<Line<'static>>,
    Vec<(&'static str, &'static str)>,
);

pub(crate) fn path_line(
    prefix: &str,
    path: &std::path::Path,
    width: usize,
    style: Style,
) -> Line<'static> {
    let p = display_name(path.as_os_str().as_encoded_bytes());
    let room = width.saturating_sub(prefix.chars().count());
    Line::from(vec![
        Span::styled(prefix.to_owned(), dim()),
        Span::styled(clip_left(&p, room as u16).trim_start().to_owned(), style),
    ])
}

// ---------------------------------------------------------------- helpers

pub(crate) fn duration(secs: f64) -> String {
    let s = secs.round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub(crate) fn percent(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        (part as f64 / whole as f64 * 100.0).min(100.0)
    }
}

pub(crate) fn usage_color(pct: f64) -> Color {
    theme::role(if pct >= 90.0 {
        Role::Danger
    } else if pct >= 75.0 {
        Role::Warn
    } else {
        Role::Ok
    })
}

/// A bar of `width` cells with eighth-cell precision on a gray track.
pub(crate) fn bar(pct: f64, width: usize, color: Color) -> Span<'static> {
    let s = bar_plain(pct, width, color);
    Span::styled(s.content, s.style.bg(theme::role(Role::Track)))
}

/// A thin bar of `width` cells for a fill level: `━` (half a cell `╸`) in
/// `color` on a quiet `─` track. Without colors the two lines still differ,
/// and the ASCII screen makes them `=` and `-`.
pub(crate) fn line_bar(pct: f64, width: usize, color: Color) -> Vec<Span<'static>> {
    let halves = ((pct / 100.0 * (width * 2) as f64).round() as usize).min(width * 2);
    let mut fill = "━".repeat(halves / 2);
    if halves % 2 == 1 {
        fill.push('╸');
    }
    let used = halves.div_ceil(2);
    vec![
        Span::styled(fill, Style::new().fg(color)),
        Span::styled("─".repeat(width - used), theme::rule()),
    ]
}

/// A bar without track (calmer in long lists).
pub(crate) fn bar_plain(pct: f64, width: usize, color: Color) -> Span<'static> {
    const PARTS: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let eighths = (pct / 100.0 * (width * 8) as f64).round() as usize;
    let eighths = eighths.min(width * 8);
    let mut s: String = "█".repeat(eighths / 8);
    if eighths / 8 < width {
        s.push(PARTS[eighths % 8]);
        s.extend(std::iter::repeat_n(' ', width - eighths / 8 - 1));
    }
    Span::styled(s, Style::new().fg(color))
}

/// File names are raw bytes: show invalid UTF-8 as U+FFFD and control
/// characters as `?`, so a name can never inject terminal escapes.
pub(crate) fn display_name(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// `s` cut at the end with `…` to fit `width` cells (wide characters count
/// as two).
pub(crate) fn fit(s: &str, width: usize) -> String {
    if Span::raw(s).width() <= width {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    let mut buf = [0u8; 4];
    for ch in s.chars() {
        let w = Span::raw(&*ch.encode_utf8(&mut buf)).width();
        if used + w + 1 > width {
            break;
        }
        out.push(ch);
        used += w;
    }
    if width > 0 {
        out.push('…');
    }
    out
}

/// ` path` cut from the left (`…/end/of/path`) to fit `width` cells, so
/// the current directory name stays visible.
pub(crate) fn clip_left(path: &str, width: u16) -> String {
    let width = usize::from(width);
    let full = format!(" {path}");
    if Line::from(full.as_str()).width() <= width {
        return full;
    }
    let mut tail: &str = path;
    while !tail.is_empty() && Line::from(tail).width() + 2 > width {
        let mut chars = tail.chars();
        chars.next();
        tail = chars.as_str();
    }
    format!(" …{tail}")
}

pub(crate) fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Human readable size in binary units, e.g. `1.5 GiB`.
pub fn format_size(bytes: u64) -> String {
    let (step, units) = match crate::core::prefs::current().units {
        crate::core::prefs::Units::Binary => (1024.0, ["B", "KiB", "MiB", "GiB", "TiB", "PiB"]),
        crate::core::prefs::Units::Decimal => (1000.0, ["B", "kB", "MB", "GB", "TB", "PB"]),
    };
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= step && unit < units.len() - 1 {
        value /= step;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

/// `1 item`, `2 items`, `1,234 items`.
pub fn count(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", group(n), if n == 1 { one } else { many })
}

/// Thousands separated by commas: `1,234,567`.
pub fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
