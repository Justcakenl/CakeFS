//! Drawing of the Files view: path bar, sidebar, the list and a status bar.
//! Only the rows on screen are turned into widgets, and only they get
//! their details read (size, date, item count).

use std::time::{Duration, Instant};

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Padding, Paragraph},
};

use crate::core::keys::Group;
use crate::core::mounts::Disk;
use crate::core::prefs;
use crate::core::theme::{self, Look};
use crate::files::dir::Kind;
use crate::files::file_kind::{self, FileKind};
use crate::files::preview::Body;
use crate::files::tree::{COUNT_LIMIT, Listing};
use crate::files::views::devices::{self, DevicesView};
use crate::files::views::find::{FindView, Row as FoundRow};
use crate::files::views::look::Here;
use crate::files::views::pinned::{Pin, PinnedView, Pins};
use crate::files::views::recents::{RecentsView, Row as RecentRow};
use crate::files::views::settings::{ROWS as SETTING_ROWS, SettingsView};
use crate::files::views::trash::{Info, TrashView};
use crate::files::{BarHit, EditKind, Files, Hits, ListHit, Prompt, Side, SideHit};
use crate::storage::actions::Running;
use crate::storage::ui::status::job_status;
use crate::ui::icons;
use crate::ui::{
    HelpGroup, Role, accent, breadcrumb, centered, clip_left, count, dim, display_name,
    draw_scrollbar, fg, fit, format_size, group, hints, line_bar, padded, percent, size_style,
    spans_width, usage_color,
};
use crate::ui::{help_lines_in, hints_in};

const SIDEBAR: u16 = 22;
/// The flat sidebar grows with the screen up to this width.
const SIDEBAR_MAX: u16 = 30;
/// Time per frame for counting folder items; the rest follows next frame.
const COUNT_BUDGET: Duration = Duration::from_millis(3);

/// What the app adds to the Files screen: a running action and the
/// dry-run badge.
pub struct Extra<'a> {
    pub help: bool,
    pub job: Option<&'a Running>,
    pub dry_run: bool,
    /// A dialog is open: the status bar stays quiet.
    pub dialog: bool,
}

pub fn draw(frame: &mut Frame, area: Rect, f: &mut Files, x: &Extra) {
    let flat = Look::current() == Look::Flat;
    // Flat: a thin line under the path bar when there is height to spare.
    let rule = flat && area.height >= 16;
    let [top, line, body, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(rule)),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(area);
    f.hits = Hits {
        valid: true,
        ..Hits::default()
    };
    f.screen_size(area.width, area.height);
    let side = f.sidebar_shown() && body.width >= 60;
    // Flat: a wide screen gets a wider sidebar (22 cells up to 30); never
    // more than half the screen: the list keeps room.
    let side_w = match crate::core::prefs::current().sidebar_width {
        0 if flat => (body.width / 6).clamp(SIDEBAR, SIDEBAR_MAX),
        0 => SIDEBAR,
        n => u16::from(n),
    }
    .min(body.width / 2);
    // The columns follow the width of the whole screen.
    let screen = area.width;
    let [left, gap, list] = Layout::horizontal([
        Constraint::Length(if side { side_w } else { 0 }),
        Constraint::Length(u16::from(side)),
        Constraint::Min(0),
    ])
    .areas(body);
    // Themes with their own colors paint the bars and the sidebar (the
    // terminal themes paint nothing: the surface is the terminal's color).
    let surface = Block::new().style(Style::new().bg(theme::role(Role::Surface)));
    for r in [top, line, left, gap, status] {
        frame.render_widget(surface.clone(), r);
    }
    draw_top(frame, top, f);
    if side {
        draw_sidebar(frame, left, f, flat);
    }
    if flat {
        draw_rules(frame, line, gap);
    }
    let hit = |area, len, selected, offset| ListHit {
        area,
        len,
        selected,
        offset,
        boxed: !flat,
    };
    let shown = if let Some(v) = f.trash.as_mut() {
        draw_trash(frame, list, v, screen);
        hit(list, v.rows.len(), v.selected, v.offset)
    } else if let Some(v) = f.recents.as_mut() {
        draw_recents(frame, list, v, screen);
        hit(list, v.rows.len(), v.selected, v.offset)
    } else if let Some(v) = f.find.as_mut() {
        draw_find(frame, list, v, screen);
        hit(list, v.rows.len(), v.selected, v.offset)
    } else if let Some(v) = f.pinned.as_mut() {
        draw_pinned(frame, list, v, &mut f.pins, screen);
        hit(list, f.pins.rows.len(), v.selected, v.offset)
    } else if let Some(v) = f.devices_view.as_mut() {
        draw_devices(frame, list, v, &f.devices.list, screen);
        hit(list, f.devices.list.len(), v.selected, v.offset)
    } else if let Some(v) = f.settings.as_mut() {
        draw_settings(frame, list, v);
        match &v.keys {
            Some(k) => hit(settings_rows(list), k.len(), k.selected, k.offset),
            None => hit(
                settings_rows(list),
                SETTING_ROWS.len(),
                v.selected,
                v.offset,
            ),
        }
    } else if f.preview.is_some() && area.width >= 100 {
        // The preview pane takes the right two fifths.
        let pane_w = list.width * 2 / 5;
        let [rows, _gap, pane] = Layout::horizontal([
            Constraint::Min(0),
            Constraint::Length(1),
            Constraint::Length(pane_w),
        ])
        .areas(list);
        draw_list(frame, rows, f, screen);
        draw_preview(frame, pane, f);
        hit(rows, f.view.len(), f.selected, f.offset)
    } else {
        draw_list(frame, list, f, screen);
        hit(list, f.view.len(), f.selected, f.offset)
    };
    // An empty or unreadable folder has no rows to click.
    let rows = if f.in_view() || f.listing.is_some() {
        shown.len
    } else {
        0
    };
    f.hits.list = Some(ListHit { len: rows, ..shown });
    f.hits.bar = draw_status(frame, status, f, x);
    if let Some(m) = f.menu.as_mut() {
        // Above the status bar, which keeps showing the keys.
        let room = Rect {
            height: area.height.saturating_sub(1),
            ..area
        };
        m.drawn = m.rect(room);
        draw_menu(frame, m);
    }
    if x.help {
        // The help also covers the rule: it needs every line at 100x24.
        let under_top = Rect {
            y: line.y,
            height: line.height + body.height,
            ..body
        };
        draw_help(frame, under_top);
    }
}

/// The right-click menu: a framed list beside the click; the selected line
/// as the selected row of a list, lines that cannot be chosen dim.
fn draw_menu(frame: &mut Frame, m: &crate::files::menu::Menu) {
    let r = m.drawn;
    let inner = usize::from(r.width.saturating_sub(2));
    let shown: Vec<String> = m
        .items
        .iter()
        .map(|i| crate::core::keys::show(Group::Files, i.key))
        .collect();
    let key_w = shown.iter().map(|k| k.chars().count()).max().unwrap_or(0);
    let label_w = inner.saturating_sub(key_w + 4);
    let lines: Vec<Line> = m
        .items
        .iter()
        .enumerate()
        .map(|(n, i)| {
            let selected = n == m.selected && i.on;
            let text = format!(
                " {:<label_w$}  {:>key_w$} ",
                fit(i.label, label_w),
                shown[n]
            );
            if !i.on {
                Line::from(vec![Span::raw(" "), Span::styled(text, dim())])
            } else if selected {
                Line::from(vec![
                    Span::styled("▎", accent()),
                    Span::styled(text, accent().bold()),
                ])
                .style(theme::highlight())
            } else {
                Line::from(vec![Span::raw(" "), Span::raw(text)])
            }
        })
        .collect();
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(Role::Border));
    if let Some(t) = m.title() {
        block = block.title(Span::styled(t, theme::badge(theme::role(Role::Mark))));
    }
    frame.render_widget(Clear, r);
    frame.render_widget(Paragraph::new(lines).block(block), r);
}

/// The flat look's thin lines: under the path bar (meeting the sidebar
/// line with `┬`) and between the sidebar and the list.
fn draw_rules(frame: &mut Frame, line: Rect, gap: Rect) {
    if line.height > 0 {
        let w = usize::from(line.width);
        let text = match usize::from(gap.x.saturating_sub(line.x)) {
            at if gap.width > 0 && at < w => {
                format!("{}┬{}", "─".repeat(at), "─".repeat(w - at - 1))
            }
            _ => "─".repeat(w),
        };
        frame.render_widget(Paragraph::new(Line::styled(text, theme::rule())), line);
    }
    if gap.width > 0 {
        let bar: Vec<Line> = (0..gap.height)
            .map(|_| Line::styled("│", theme::rule()))
            .collect();
        frame.render_widget(Paragraph::new(bar), gap);
    }
}

fn draw_top(frame: &mut Frame, area: Rect, f: &Files) {
    let w = usize::from(area.width);
    if let Some(v) = &f.trash {
        let n = v.rows.len();
        let right = if w >= 50 && n > 0 {
            format!("{}/{} ", v.selected + 1, n)
        } else {
            String::new()
        };
        let title = match v.strays.len() {
            0 => " Trash".to_owned(),
            1 => " Trash · 1 info file without an item (C removes it)".to_owned(),
            n => format!(" Trash · {n} info files without an item (C removes them)"),
        };
        let left = fit(&title, w.saturating_sub(right.chars().count()));
        let gap = w.saturating_sub(left.chars().count() + right.chars().count());
        let line = Line::from(vec![
            Span::styled(left, accent().bold()),
            Span::raw(" ".repeat(gap)),
            Span::styled(right, dim()),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return;
    }
    if let Some(v) = &f.devices_view {
        let n = f.devices.list.len();
        let right = if w >= 50 && n > 0 {
            format!("{}/{} ", v.selected + 1, n)
        } else {
            String::new()
        };
        let left = fit(" Devices", w.saturating_sub(right.chars().count()));
        let gap = w.saturating_sub(left.chars().count() + right.chars().count());
        let line = Line::from(vec![
            Span::styled(left, accent().bold()),
            Span::raw(" ".repeat(gap)),
            Span::styled(right, dim()),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return;
    }
    if let Some(v) = &f.pinned {
        let n = f.pins.rows.len();
        let right = if w >= 50 && n > 0 {
            format!("{}/{} ", v.selected + 1, n)
        } else {
            String::new()
        };
        let left = fit(" Pinned folders", w.saturating_sub(right.chars().count()));
        let gap = w.saturating_sub(left.chars().count() + right.chars().count());
        let line = Line::from(vec![
            Span::styled(left, accent().bold()),
            Span::raw(" ".repeat(gap)),
            Span::styled(right, dim()),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return;
    }
    if let Some(s) = &f.settings {
        let title = if s.keys.is_some() {
            " Settings › Keys"
        } else {
            " Settings"
        };
        let line = Line::from(Span::styled(fit(title, w), accent().bold()));
        frame.render_widget(Paragraph::new(line), area);
        return;
    }
    if let Some(v) = &f.find {
        let n = v.rows.len();
        let right = if w < 50 {
            String::new()
        } else if let Some(names) = v.indexing() {
            format!("indexing… {} names ", group(names as u64))
        } else if v.typing || n == 0 {
            let more = if v.more { "+" } else { "" };
            match v.total {
                0 => String::new(),
                1 if !v.more => "1 hit ".to_owned(),
                t => format!("{}{more} hits ", group(t as u64)),
            }
        } else {
            let more = if v.more { "+" } else { "" };
            format!("{}/{}{more} ", v.selected + 1, group(v.total as u64))
        };
        let base = display_name(v.base.as_os_str().as_encoded_bytes());
        let title = format!(
            " Find \u{201c}{}\u{201d} in {base}",
            display_name(v.text.as_bytes())
        );
        let left = fit(&title, w.saturating_sub(right.chars().count()));
        let gap = w.saturating_sub(Span::raw(left.as_str()).width() + right.chars().count());
        let line = Line::from(vec![
            Span::styled(left, accent().bold()),
            Span::raw(" ".repeat(gap)),
            Span::styled(right, dim()),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return;
    }
    if let Some(v) = &f.recents {
        let n = v.rows.len();
        let left_out = if v.skipped > 0 {
            format!("{} left out · ", group(v.skipped as u64))
        } else {
            String::new()
        };
        let right = if w >= 50 && n > 0 {
            format!("{left_out}{}/{} ", v.selected + 1, n)
        } else {
            String::new()
        };
        let left = fit(" Recent files", w.saturating_sub(right.chars().count()));
        let gap = w.saturating_sub(left.chars().count() + right.chars().count());
        let line = Line::from(vec![
            Span::styled(left, accent().bold()),
            Span::raw(" ".repeat(gap)),
            Span::styled(right, dim()),
        ]);
        frame.render_widget(Paragraph::new(line), area);
        return;
    }
    let right = match &f.listing {
        Some(_) if w >= 50 => {
            let arrow = if f.sorting.reverse { "↑" } else { "↓" };
            format!(
                "sort: {} {arrow} · {}/{} ",
                f.sorting.order.label(),
                (f.selected + 1).min(f.view.len()),
                f.view.len()
            )
        }
        _ => String::new(),
    };
    let rw = right.chars().count();
    let icon_w = if w >= 30 { 2 } else { 0 };
    let mut spans = breadcrumb(&f.path.to_string_lossy(), w.saturating_sub(rw + 1 + icon_w));
    if icon_w > 0 {
        let home = std::env::var_os("HOME").is_some_and(|h| f.path == std::path::Path::new(&h));
        let raw = f
            .path
            .file_name()
            .map_or(&b""[..], |n| n.as_encoded_bytes());
        let icon = if home {
            icons::home()
        } else {
            icons::place(raw)
        };
        spans.insert(1, Span::styled(icon, accent()));
    }
    let used = spans_width(&spans);
    spans.push(Span::raw(" ".repeat(w.saturating_sub(used + rw))));
    spans.push(Span::styled(right, dim()));
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_sidebar(frame: &mut Frame, area: Rect, f: &mut Files, flat: bool) {
    let w = usize::from(area.width);
    let on = Sections::of(f, flat);
    let mut lines: Vec<(Line<'static>, Option<Side>)> =
        vec![(Line::from(""), None), (heading(" HOME", on.home), None)];
    for (i, p) in f.places.iter().enumerate() {
        let raw = p.file_name().map_or(&b""[..], |n| n.as_encoded_bytes());
        let name = display_name(raw);
        let here = !f.in_view() && f.path.starts_with(p);
        let key = if flat {
            format!(" {}", icons::place(raw))
        } else if i < 9 {
            format!(" {} ", i + 1)
        } else {
            "   ".to_owned()
        };
        let line = Line::from(vec![
            Span::styled(key, if flat && here { accent() } else { dim() }),
            Span::styled(
                fit(&name, w.saturating_sub(4)),
                if here { accent() } else { Style::new() },
            ),
        ]);
        let line = pill(line, flat && here, w);
        lines.push((line, Some(Side::Place(i))));
    }
    let h = usize::from(area.height);
    // A view's icon in the flat look (its key without Nerd icons), else its key.
    let view = |v: icons::View, key: &str, name: &str, open: bool, side: Side| {
        let mark = if flat {
            icons::view(v).to_owned()
        } else {
            format!("{key} ")
        };
        let line = Line::from(vec![
            Span::styled(
                format!(" {mark}"),
                if flat && open { accent() } else { dim() },
            ),
            Span::styled(
                fit(name, w.saturating_sub(4)),
                if open { accent() } else { Style::new() },
            ),
        ]);
        (pill(line, flat && open, w), Some(side))
    };
    let views = [
        (Line::from(""), None),
        (heading(" VIEWS", on.views), None),
        view(
            icons::View::Recents,
            "H",
            "Recents",
            f.recents.is_some(),
            Side::Recents,
        ),
        view(
            icons::View::Trash,
            "T",
            "Trash",
            f.trash.is_some(),
            Side::Trash,
        ),
        view(
            icons::View::Pinned,
            "'",
            "Pinned",
            f.pinned.is_some(),
            Side::Pinned,
        ),
        view(
            icons::View::Devices,
            "V",
            "Devices",
            f.devices_view.is_some(),
            Side::Devices,
        ),
        view(
            icons::View::Settings,
            ",",
            "Settings",
            f.settings.is_some(),
            Side::Settings,
        ),
    ];
    let rest = h.saturating_sub(2 + views.len());
    let mut more = pinned_lines(f, w, rest, flat, on.pinned);
    more.extend(device_lines(
        f,
        w,
        rest.saturating_sub(more.len()),
        flat,
        on.devices,
    ));
    let home = rest
        .saturating_sub(more.len())
        .max(lines.len().min(rest / 2));
    lines.truncate(home);
    lines.extend(more);
    lines.truncate(rest);
    if flat {
        // A heading cut off from its entries goes too (with its blank line).
        while lines.last().is_some_and(|(_, side)| side.is_none()) {
            lines.pop();
        }
    }
    lines.extend(views);
    lines.truncate(h.saturating_sub(2));
    while lines.len() < h.saturating_sub(1) {
        lines.push((Line::from(""), None));
    }
    let side_keys = [("?", "help"), ("b", "hide")];
    let keys = hints_in(Group::Files, &side_keys, w, false);
    let footer = area.y + u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let key_hits = if footer < area.y + area.height {
        crate::ui::hint_hits(&side_keys, &keys, area.x, footer)
    } else {
        Vec::new()
    };
    lines.push((Line::from(keys), None));
    let targets = lines
        .iter()
        .enumerate()
        .filter_map(|(y, (_, side))| Some((u16::try_from(y).ok()?, (*side)?)))
        .collect();
    f.hits.side = Some(SideHit {
        area,
        lines: targets,
        keys: key_hits,
    });
    let lines: Vec<Line> = lines.into_iter().map(|(line, _)| line).collect();
    frame.render_widget(Paragraph::new(lines), area);
}

/// Which sidebar heading holds the place shown (flat look only; the
/// boxed look keeps every heading dim).
#[derive(Clone, Copy, Default)]
struct Sections {
    home: bool,
    pinned: bool,
    views: bool,
    devices: bool,
}

impl Sections {
    fn of(f: &Files, flat: bool) -> Sections {
        if !flat {
            return Sections::default();
        }
        if f.in_view() {
            return Sections {
                views: true,
                ..Sections::default()
            };
        }
        let pinned = f.pins.rows.iter().any(|p| p.path == f.path);
        let home = !pinned
            && f.places
                .first()
                .and_then(|p| p.parent())
                .is_some_and(|h| f.path.starts_with(h));
        let devices = !pinned
            && !home
            && f.devices
                .list
                .iter()
                .any(|d| f.path.starts_with(&d.mount_point) && d.mount_point.parent().is_some());
        Sections {
            home,
            pinned,
            views: false,
            devices,
        }
    }
}

/// The second line of a disk in the flat sidebar: a bar of the space used
/// (yellow from 75%, red from 90%) and the percentage, in `room` cells;
/// with too little room for a bar, the free space as before.
fn disk_usage(d: &Disk, room: usize) -> Vec<Span<'static>> {
    let pct = percent(d.used, d.used + d.free);
    let label = format!(" {:>3.0}%", pct.floor());
    let bar_w = room.saturating_sub(label.len()).min(12);
    if d.used + d.free == 0 || bar_w < 4 || !crate::core::prefs::current().disk_bars {
        let free = format!("{} free", format_size(d.free));
        return vec![Span::styled(format!("   {}", fit(&free, room)), dim())];
    }
    let mut spans = vec![Span::raw("   ")];
    spans.extend(line_bar(pct, bar_w, usage_color(pct)));
    spans.push(Span::styled(label, dim()));
    spans
}

/// The place shown in the flat sidebar: a tinted pill with its icon and
/// name in the accent color (as the selected row of a list).
fn pill(line: Line<'static>, on: bool, w: usize) -> Line<'static> {
    if !on {
        return line;
    }
    let spans = line
        .spans
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            let style = if i == 0 { accent() } else { accent().bold() };
            Span::styled(s.content, style)
        })
        .collect();
    padded(spans, w.saturating_sub(1)).style(theme::highlight())
}

/// A sidebar heading: dim, or in the accent color when it holds the
/// place shown.
fn heading(text: &'static str, on: bool) -> Line<'static> {
    Line::from(Span::styled(text, if on { accent() } else { dim() }))
}

/// The PINNED part of the sidebar (nothing without pins): the folder
/// names, a pin that is gone dimmed and struck through. Only the pins
/// shown (at most `room` lines) are looked at.
fn pinned_lines(
    f: &mut Files,
    w: usize,
    room: usize,
    flat: bool,
    on: bool,
) -> Vec<(Line<'static>, Option<Side>)> {
    if f.pins.rows.is_empty() || room < 3 {
        return Vec::new();
    }
    let in_view = f.in_view();
    let mut lines = vec![(Line::from(""), None), (heading(" PINNED", on), None)];
    let shown = f.pins.rows.len().min(room.saturating_sub(lines.len()));
    for i in 0..shown {
        f.pins.want(i);
        let p = &f.pins.rows[i];
        let name = pin_name(&p.path);
        let here = !in_view && f.path == p.path;
        let style = match p.here {
            Here::Gone => dim().add_modifier(Modifier::CROSSED_OUT),
            _ if here => accent(),
            _ => Style::new(),
        };
        let lead = if flat {
            let raw = p
                .path
                .file_name()
                .map_or(&b""[..], |n| n.as_encoded_bytes());
            Span::styled(
                format!(" {}", icons::place(raw)),
                if here { accent() } else { dim() },
            )
        } else {
            Span::raw("   ")
        };
        let line = Line::from(vec![
            lead,
            Span::styled(fit(&name, w.saturating_sub(4)), style),
        ]);
        let line = pill(line, flat && here && p.here != Here::Gone, w);
        lines.push((line, Some(Side::Pin(i))));
    }
    f.pins.send();
    lines
}

/// The preview pane: what the selected entry is, read off the key path.
/// Lines are cut to the pane; only the lines that fit are drawn.
fn draw_preview(frame: &mut Frame, area: Rect, f: &mut Files) {
    let selected = f.selected_path();
    let Some(p) = f.preview.as_mut() else {
        return;
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(dim())
        .title(Span::styled(" Preview ", dim()))
        .padding(Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let (w, h) = (usize::from(inner.width), usize::from(inner.height));
    if w == 0 || h == 0 {
        return;
    }
    let Some(path) = selected else {
        return;
    };
    p.want(&path);
    let mut lines = Vec::with_capacity(h);
    match &p.shown {
        Some((shown, preview)) if *shown == path => {
            for (label, value) in &preview.facts {
                lines.push(Line::from(vec![
                    Span::styled(format!("{label:<9}"), dim()),
                    Span::raw(fit(value, w.saturating_sub(9))),
                ]));
            }
            if !preview.facts.is_empty() {
                lines.push(Line::from(Span::styled("─".repeat(w), theme::rule())));
            }
            let note = |text: &str| Line::from(Span::styled(fit(text, w), dim().italic()));
            match &preview.body {
                Body::Text(text) => lines.extend(text.iter().map(|l| Line::from(fit(l, w)))),
                Body::Binary => lines.push(note("Binary file: not shown")),
                Body::Folder(names, more) => {
                    if names.is_empty() {
                        lines.push(note("Empty folder"));
                    }
                    lines.extend(names.iter().map(|n| Line::from(fit(n, w))));
                    if *more {
                        lines.push(note("… and more"));
                    }
                }
                Body::Link(target) => {
                    lines.push(note(&format!("Link to {target} (not followed)")));
                }
                Body::Special(what) => lines.push(note(what)),
                Body::Problem(why) => lines.push(note(why)),
            }
        }
        _ => lines.push(Line::from(Span::styled("…", dim()))),
    }
    lines.truncate(h);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The DEVICES part of the sidebar (nothing without disks): each disk's
/// name and free space, at most `room` lines. The flat look puts the free
/// space on a dim line under the name.
fn device_lines(
    f: &Files,
    w: usize,
    room: usize,
    flat: bool,
    on: bool,
) -> Vec<(Line<'static>, Option<Side>)> {
    // Lines per disk; a heading needs room for at least one disk.
    let per = if flat { 2 } else { 1 };
    if f.devices.list.is_empty() || room < 2 + per {
        return Vec::new();
    }
    let mut lines = vec![(Line::from(""), None), (heading(" DEVICES", on), None)];
    let shown = f.devices.list.len().min((room - lines.len()) / per);
    for (i, d) in f.devices.list[..shown].iter().enumerate() {
        let free = format_size(d.free);
        let name_w = w.saturating_sub(4 + free.chars().count() + 1);
        let here =
            !f.in_view() && f.path.starts_with(&d.mount_point) && d.mount_point.parent().is_some();
        let style = if here { accent() } else { Style::new() };
        if flat {
            let name = Line::from(vec![
                Span::styled(
                    format!(" {}", icons::disk(d)),
                    if here { accent() } else { dim() },
                ),
                Span::styled(fit(&devices::name(d), w.saturating_sub(4)), style),
            ]);
            let space = Line::from(disk_usage(d, w.saturating_sub(4)));
            lines.push((pill(name, here, w), Some(Side::Device(i))));
            lines.push((space, Some(Side::Device(i))));
            continue;
        }
        let line = Line::from(vec![
            Span::raw("   "),
            Span::styled(cell(&devices::name(d), name_w), style),
            Span::styled(free, dim()),
        ]);
        lines.push((line, Some(Side::Device(i))));
    }
    lines
}

/// The devices list: name, where it is mounted, file system, free space.
fn draw_devices(frame: &mut Frame, area: Rect, v: &mut DevicesView, list: &[Disk], screen: u16) {
    if area.height == 0 || area.width < 4 {
        return;
    }
    if list.is_empty() {
        let text = "No disks found";
        let p = Paragraph::new(Line::from(Span::styled(text, dim()))).centered();
        frame.render_widget(p, centered(area, area.width, 1));
        return;
    }
    v.selected = v.selected.min(list.len() - 1);
    let (selected, offset) = (v.selected, v.offset);
    (v.offset, v.page) = draw_rows(frame, area, list.len(), selected, offset, |i, w| {
        device_row(&list[i], w, screen)
    });
}

/// The settings, one row each, and below them where a change is saved.
fn draw_settings(frame: &mut Frame, area: Rect, v: &mut SettingsView) {
    if area.height == 0 || area.width < 4 {
        return;
    }
    let foot = area.height - settings_rows(area).height;
    let rows = settings_rows(area);
    let text = match (&v.file, v.dry_run) {
        (_, true) => "--dry-run: a change is used now, but not saved".to_owned(),
        (Some(p), false) => format!("A change is saved at once in {}", p.display()),
        (None, false) => "Not saved: no place for the config file (HOME is not set)".to_owned(),
    };
    if let Some(k) = v.keys.as_mut() {
        draw_keys(frame, area, k, &text);
        return;
    }
    let text = match &v.field {
        Some(f) => f.prompt(),
        None => text,
    };
    let lines: Vec<_> = SETTING_ROWS.iter().map(|&r| v.line(r)).collect();
    let (selected, offset) = (v.selected, v.offset);
    (v.offset, v.page) = draw_rows(frame, rows, lines.len(), selected, offset, |i, w| {
        setting_row(&lines[i], w)
    });
    if foot > 1 && v.row() == crate::files::views::settings::Row::Theme {
        let sample = Rect {
            y: area.y + area.height - 2,
            height: 1,
            ..area
        };
        frame.render_widget(Paragraph::new(theme_sample()), sample);
    }
    // A field is shown also without room for the footer.
    if foot > 0 || v.field.is_some() {
        let note = Rect {
            y: area.y + area.height - 1,
            height: 1,
            ..area
        };
        let w = usize::from(area.width).saturating_sub(1);
        let style = if v.field.is_some() {
            accent().bold()
        } else {
            dim()
        };
        // A long text keeps its end (where the cursor is) in view.
        let shown = if v.field.is_some() && text.chars().count() > w {
            let skip = text.chars().count() - w + 1;
            format!("…{}", text.chars().skip(skip).collect::<String>())
        } else {
            fit(&text, w)
        };
        let line = Line::from(Span::styled(format!(" {shown}"), style));
        frame.render_widget(Clear, note);
        frame.render_widget(Paragraph::new(line), note);
    }
}

/// The Keys screen: every action, its keys and `(default)`/`(changed)`;
/// the last line asks the question of the moment (always shown, also
/// without room for the footer).
fn draw_keys(
    frame: &mut Frame,
    area: Rect,
    k: &mut crate::files::views::keys::KeysView,
    saved: &str,
) {
    let rows = settings_rows(area);
    let lines: Vec<_> = (0..k.len()).map(|i| k.line(i)).collect();
    let (selected, offset) = (k.selected, k.offset);
    (k.offset, k.page) = draw_rows(frame, rows, lines.len(), selected, offset, |i, w| {
        let (label, keys, note) = &lines[i];
        // Narrow: the label gives way first, the note keeps 20 cells.
        let a = w.min(26).min(w.saturating_sub(32)).max(w.min(12));
        let b = w.saturating_sub(a).min(12);
        let c = w - a - b;
        vec![
            Span::raw(cell(label, a)),
            Span::styled(cell(keys, b), accent()),
            Span::styled(cell(note, c), dim()),
        ]
    });
    let (text, style) = match k.prompt() {
        Some(p) => (p, accent().bold()),
        None if rows.height == area.height => return,
        None => (saved.to_owned(), dim()),
    };
    let note = Rect {
        y: area.y + area.height - 1,
        height: 1,
        ..area
    };
    let w = usize::from(area.width).saturating_sub(1);
    frame.render_widget(Clear, note);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!(" {}", fit(&text, w)),
            style,
        ))),
        note,
    );
}

/// One line in the current theme: each kind of thing in its color.
fn theme_sample() -> Line<'static> {
    let (exec, _) = file_icon(FileKind::Exec);
    Line::from(vec![
        Span::styled(" Sample: ", dim()),
        Span::styled(format!("{}folder ", icon(Kind::Dir)), fg(Role::Dir)),
        Span::styled(format!("{}link ", icon(Kind::Symlink)), fg(Role::Link)),
        Span::styled(format!("{exec}program "), fg(Role::Exec)),
        Span::styled("archive ", fg(Role::Archive)),
        Span::styled("image ", fg(Role::Image)),
        Span::styled("music ", fg(Role::Media)),
        Span::styled("selected", accent().patch(theme::highlight())),
        Span::raw(" "),
        Span::styled(" DRY-RUN ", theme::badge(theme::role(Role::Warn))),
        Span::styled(" error", fg(Role::Danger)),
    ])
}

/// The part of the Settings area with the rows (the rest: where a change
/// is saved).
fn settings_rows(area: Rect) -> Rect {
    let foot = if area.height >= 10 { 2 } else { 0 };
    Rect {
        height: area.height - foot,
        ..area
    }
}

/// Name, value and note of a setting, exactly `w` cells wide.
fn setting_row((label, value, note): &(&str, String, String), w: usize) -> Vec<Span<'static>> {
    let a = w.min(14);
    let b = w.saturating_sub(a).min(20);
    let c = w - a - b;
    vec![
        Span::raw(cell(label, a)),
        Span::styled(cell(value, b), accent()),
        Span::styled(cell(note, c), dim()),
    ]
}

/// Icon, name, mount point, file system and "x free of y", exactly `w`
/// cells wide.
fn device_row(d: &Disk, w: usize, screen: u16) -> Vec<Span<'static>> {
    let space = format!("{} free of {}", format_size(d.free), format_size(d.total));
    // "1023.9 GiB free of 1023.9 GiB" is the longest: 29 cells.
    let space_w = if w >= 56 && screen >= NAME_ONLY {
        30
    } else {
        0
    };
    let fs_w = if w >= 72 && screen >= NAME_ONLY { 8 } else { 0 };
    let rest = w.saturating_sub(4 + space_w + fs_w);
    let (name_w, at_w) = if w >= 60 {
        let n = rest * 2 / 5;
        (n, rest - n)
    } else {
        (rest, 0)
    };
    let mut spans = vec![
        Span::raw("  "),
        Span::styled(icons::disk(d), fg(Role::Dir).bold()),
        Span::styled(cell(&devices::name(d), name_w), Style::new().bold()),
    ];
    if at_w > 0 {
        let at = display_name(d.mount_point.as_os_str().as_encoded_bytes());
        spans.push(Span::styled(folder_cell(&at, at_w), dim()));
    }
    if fs_w > 0 {
        spans.push(Span::styled(cell(&d.fstype, fs_w), dim()));
    }
    if space_w > 0 {
        spans.push(Span::styled(format!("{space:>w$}", w = space_w), dim()));
    }
    let used = spans_width(&spans);
    spans.push(Span::raw(" ".repeat(w.saturating_sub(used))));
    spans
}

/// The last part of a pin's path (`/` for the root).
fn pin_name(path: &std::path::Path) -> String {
    path.file_name()
        .map_or_else(|| "/".to_owned(), |n| display_name(n.as_encoded_bytes()))
}

/// The pinned folders list: name, where it is, and whether it is gone.
fn draw_pinned(frame: &mut Frame, area: Rect, v: &mut PinnedView, pins: &mut Pins, screen: u16) {
    if area.height == 0 || area.width < 4 {
        return;
    }
    if pins.rows.is_empty() {
        let text = "No pinned folders: P in a folder pins it";
        let p = Paragraph::new(Line::from(Span::styled(text, dim()))).centered();
        frame.render_widget(p, centered(area, area.width, 1));
        return;
    }
    v.selected = v.selected.min(pins.rows.len() - 1);
    let (len, selected, offset) = (pins.rows.len(), v.selected, v.offset);
    (v.offset, v.page) = draw_rows(frame, area, len, selected, offset, |i, w| {
        pins.want(i);
        pin_row(&pins.rows[i], w, screen)
    });
    pins.send();
}

/// Icon, name, folder and state of a pin, exactly `w` cells wide.
fn pin_row(p: &Pin, w: usize, screen: u16) -> Vec<Span<'static>> {
    let gone = p.here == Here::Gone;
    let (icon, icon_style) = if gone {
        ("  ", dim())
    } else {
        (icon(Kind::Dir), fg(Role::Dir).bold())
    };
    let state_w = if w >= 50 && screen >= NAME_ONLY {
        14
    } else {
        0
    };
    let rest = w.saturating_sub(4 + state_w);
    let (name_w, from_w) = if w >= 60 {
        let n = rest * 2 / 5;
        (n, rest - n)
    } else {
        (rest, 0)
    };
    let name_style = if gone {
        dim().add_modifier(Modifier::CROSSED_OUT)
    } else {
        Style::new().bold()
    };
    let mut spans = vec![
        Span::raw("  "),
        Span::styled(icon, icon_style),
        Span::styled(cell(&pin_name(&p.path), name_w), name_style),
    ];
    if from_w > 0 {
        let folder = p.path.parent().map_or_else(String::new, |d| {
            display_name(d.as_os_str().as_encoded_bytes())
        });
        spans.push(Span::styled(folder_cell(&folder, from_w), dim()));
    }
    if state_w > 0 {
        let text = match p.here {
            Here::Gone => "gone",
            Here::Is(Kind::Dir, _) => "",
            Here::Is(..) => "not a folder",
            Here::Unread | Here::Asked(_) => "…",
        };
        spans.push(Span::styled(format!("{text:>w$}", w = state_w), dim()));
    }
    let used = spans_width(&spans);
    spans.push(Span::raw(" ".repeat(w.saturating_sub(used))));
    spans
}

/// The icon of an entry (with its space) in the chosen icon set. The
/// ASCII set is what the ASCII screen makes of the Unicode one.
fn icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Dir => icons::folder(b"", false),
        Kind::File => icons::file(FileKind::Plain),
        Kind::Symlink => icons::link(),
        Kind::Other => icons::special(),
    }
}

/// The icon (with its space) and its style for a regular file of sort `k`.
fn file_icon(k: FileKind) -> (&'static str, Style) {
    let style = match k {
        FileKind::Exec => fg(Role::Exec),
        FileKind::Archive => fg(Role::Archive),
        FileKind::Image => fg(Role::Image),
        FileKind::Audio | FileKind::Video => fg(Role::Media),
        FileKind::Plain | FileKind::Code | FileKind::Text | FileKind::Pdf | FileKind::Config => {
            dim()
        }
    };
    (icons::file(k), style)
}

/// Width of the right-hand columns (size or items, date).
struct Cols {
    size: usize,
    date: usize,
}

/// Below this screen width a row is only icon and name.
const NAME_ONLY: u16 = 60;

impl Cols {
    /// For a list `w` cells wide on a screen `screen` columns wide: below
    /// [`NAME_ONLY`] icon and name only, below [`prefs::WIDE`] no date.
    fn for_width(w: usize, screen: u16) -> Cols {
        Cols {
            size: if w >= 40 && screen >= NAME_ONLY {
                15
            } else {
                0
            },
            date: if w >= 64 && screen >= prefs::WIDE {
                14
            } else {
                0
            },
        }
    }
}

fn draw_list(frame: &mut Frame, area: Rect, f: &mut Files, screen: u16) {
    let h = usize::from(area.height);
    if h == 0 || area.width < 4 {
        return;
    }
    let Some(listing) = f.listing.as_mut() else {
        let text = f.message.clone().unwrap_or_default();
        let p = Paragraph::new(Line::from(Span::styled(text, dim()))).centered();
        frame.render_widget(p, centered(area, area.width, 1));
        return;
    };
    if f.view.is_empty() {
        let w = usize::from(area.width);
        let (text, keys): (&str, &[(&str, &str)]) = if f.filter.is_empty() {
            (
                "This folder is empty",
                &[("n", "new folder"), ("N", "new file")],
            )
        } else {
            ("No matches", &[("Esc", "clear the filter")])
        };
        let lines = vec![
            Line::from(Span::styled(text, dim().italic())).centered(),
            Line::from(""),
            Line::from(hints_in(Group::Files, keys, w, false)).centered(),
        ];
        frame.render_widget(Paragraph::new(lines), centered(area, area.width, 3));
        return;
    }
    // A rounded box around the selected row needs two extra lines.
    let flat = Look::current() == Look::Flat;
    let boxed = !flat && h >= 8;
    let rows_fit = if boxed { h - 2 } else { h };
    f.page = rows_fit;
    if f.selected < f.offset {
        f.offset = f.selected;
    } else if f.selected >= f.offset + rows_fit {
        f.offset = f.selected + 1 - rows_fit;
    }
    // A taller screen (or fewer rows) shows rows above, never empty rows.
    f.offset = f.offset.min(f.view.len().saturating_sub(rows_fit));
    let scrollbar = f.view.len() > rows_fit;
    let w = usize::from(area.width) - usize::from(scrollbar);
    let cols = Cols::for_width(w, screen);
    let now = now_secs();
    let start = Instant::now();
    let mut pending = false;
    let mut lines = Vec::with_capacity(h);
    let end = (f.offset + rows_fit).min(f.view.len());
    for pos in f.offset..end {
        let i = f.view[pos] as usize;
        listing.stat(i);
        if listing.rows[i].entry.kind == Kind::Dir && !listing.rows[i].counted {
            if start.elapsed() < COUNT_BUDGET {
                listing.count(i);
            } else {
                pending = true;
            }
        }
        let selected = pos == f.selected;
        if selected && boxed {
            let border = fg(Role::Border);
            let bar = "─".repeat(w.saturating_sub(2));
            lines.push(Line::styled(format!("╭{bar}╮"), border));
            let mut spans = vec![Span::styled("│", border)];
            spans.extend(row_spans(listing, i, w - 2, &cols, now));
            spans.push(Span::styled("│", border));
            lines.push(Line::from(spans));
            lines.push(Line::styled(format!("╰{bar}╯"), border));
        } else {
            let mut spans = vec![Span::raw(" ")];
            spans.extend(row_spans(listing, i, w - 2, &cols, now));
            spans.push(Span::raw(" "));
            lines.push(plain_row(spans, selected, flat));
        }
    }
    f.pending = pending;
    frame.render_widget(Paragraph::new(lines), area);
    if scrollbar {
        let bar = Rect {
            x: area.x + area.width - 1,
            width: 1,
            ..area
        };
        draw_scrollbar(frame, bar, f.offset, f.view.len());
    }
}

/// The trash view: name, where it came from, when it was deleted, size.
fn draw_trash(frame: &mut Frame, area: Rect, v: &mut TrashView, screen: u16) {
    let h = usize::from(area.height);
    if h == 0 || area.width < 4 {
        return;
    }
    if v.rows.is_empty() {
        let text = v
            .errors
            .first()
            .map_or("The trash is empty", String::as_str);
        let p = Paragraph::new(Line::from(Span::styled(text.to_owned(), dim()))).centered();
        frame.render_widget(p, centered(area, area.width, 1));
        return;
    }
    let (len, selected, offset) = (v.rows.len(), v.selected, v.offset);
    (v.offset, v.page) = draw_rows(frame, area, len, selected, offset, |i, w| {
        v.load(i);
        trash_row(v, i, w, screen)
    });
}

/// The recent files view: name, folder, last use, size.
fn draw_recents(frame: &mut Frame, area: Rect, v: &mut RecentsView, screen: u16) {
    if area.height == 0 || area.width < 4 {
        return;
    }
    if v.rows.is_empty() {
        let text = match &v.error {
            _ if v.loading() => "Loading…".to_owned(),
            Some(e) => e.clone(),
            None => "No recent files".to_owned(),
        };
        let p = Paragraph::new(Line::from(Span::styled(text, dim()))).centered();
        frame.render_widget(p, centered(area, area.width, 1));
        return;
    }
    let now = now_secs();
    let (len, selected, offset) = (v.rows.len(), v.selected, v.offset);
    // Only rows on screen get looked at (each once, off this thread).
    let (offset, page) = draw_rows(frame, area, len, selected, offset, |i, w| {
        v.want(i);
        recent_row(&v.rows[i], w, now, screen)
    });
    v.send();
    (v.offset, v.page) = (offset, page);
}

fn draw_find(frame: &mut Frame, area: Rect, v: &mut FindView, screen: u16) {
    if area.height == 0 || area.width < 4 {
        return;
    }
    if v.rows.is_empty() {
        let text = if let Some(e) = &v.error {
            e.clone()
        } else if let Some(names) = v.indexing() {
            format!("Indexing the names… {}", group(names as u64))
        } else if v.text.is_empty() {
            "Type to find names below this folder".to_owned()
        } else if v.searching() {
            "Searching…".to_owned()
        } else {
            "Nothing found".to_owned()
        };
        let p = Paragraph::new(Line::from(Span::styled(text, dim()))).centered();
        frame.render_widget(p, centered(area, area.width, 1));
        return;
    }
    let (len, selected, offset) = (v.rows.len(), v.selected, v.offset);
    let base = v.base.clone();
    // Only rows on screen get looked at again (each once, off this thread).
    let (offset, page) = draw_rows(frame, area, len, selected, offset, |i, w| {
        v.want(i);
        find_row(&v.rows[i], &base, w, screen)
    });
    v.send();
    (v.offset, v.page) = (offset, page);
}

/// Icon, name, folder (below the searched one) and size of a hit, exactly
/// `w` cells wide; a hit that is gone now is crossed out.
fn find_row(h: &FoundRow, base: &std::path::Path, w: usize, screen: u16) -> Vec<Span<'static>> {
    let bytes = |p: &std::path::Path| display_name(p.as_os_str().as_encoded_bytes());
    let file_name = h
        .path
        .file_name()
        .map(|n| n.as_encoded_bytes())
        .unwrap_or_default();
    let gone = h.here == Here::Gone;
    let (kind, size) = h.here.known().map_or((h.kind, None), |(k, s)| (k, Some(s)));
    let (icon, icon_style) = match kind {
        Kind::Dir => (icon(Kind::Dir), fg(Role::Dir).bold()),
        Kind::Symlink => (icon(Kind::Symlink), fg(Role::Link)),
        Kind::File => file_icon(file_kind::of(file_name, false)),
        Kind::Other => (icon(Kind::Other), fg(Role::Special)),
    };
    let size_w = if w >= 50 && screen >= NAME_ONLY {
        11
    } else {
        0
    };
    let rest = w.saturating_sub(4 + size_w);
    let (name_w, from_w) = if w >= 60 {
        let n = rest * 2 / 5;
        (n, rest - n)
    } else {
        (rest, 0)
    };
    let boxed = Look::current() == Look::Boxed;
    let mut name = display_name(file_name);
    if kind == Kind::Dir && boxed {
        name.push('/');
    }
    let name_style = if gone {
        dim().add_modifier(Modifier::CROSSED_OUT)
    } else if kind == Kind::Dir && boxed {
        Style::new().bold()
    } else {
        Style::new()
    };
    let mut spans = vec![
        Span::raw("  "),
        Span::styled(icon, icon_style),
        Span::styled(cell(&name, name_w), name_style),
    ];
    if from_w > 0 {
        // The folder below the searched one (`.`: right in it).
        let folder = h
            .path
            .parent()
            .and_then(|p| p.strip_prefix(base).ok())
            .filter(|p| !p.as_os_str().is_empty())
            .map_or_else(|| ".".to_owned(), bytes);
        spans.push(Span::styled(folder_cell(&folder, from_w), dim()));
    }
    if size_w > 0 {
        let text = match (kind, size) {
            _ if gone => "gone".to_owned(),
            (Kind::Dir, _) => "folder".to_owned(),
            (Kind::File, Some(s)) => format_size(s),
            (Kind::Symlink, _) => "link".to_owned(),
            _ => String::new(),
        };
        spans.push(Span::styled(format!("{text:>w$}", w = size_w), dim()));
    }
    let used = spans_width(&spans);
    spans.push(Span::raw(" ".repeat(w.saturating_sub(used))));
    spans
}

/// What the status bar says about a search and its index.
fn find_status(v: &FindView) -> String {
    let more = if v.more { "+" } else { "" };
    let hits = match v.total {
        1 if !v.more => "1 hit".to_owned(),
        n => format!("{}{more} hits", group(n as u64)),
    };
    let mut text = format!(" {hits} in {} ms", v.took.as_millis());
    if v.total > v.rows.len() {
        text.push_str(&format!(" · best {} shown", group(v.rows.len() as u64)));
    }
    if v.updating() {
        text.push_str(" · indexing again…");
    } else if let Some(ix) = &v.index {
        let min = ix.age().as_secs() / 60;
        text.push_str(&match min {
            0 => " · indexed just now".to_owned(),
            m => format!(" · indexed {m} min ago"),
        });
        if ix.unreadable > 0 {
            let s = if ix.unreadable == 1 { "" } else { "s" };
            text.push_str(&format!(
                " · {} folder{s} not readable",
                group(ix.unreadable)
            ));
        }
        if ix.full {
            text.push_str(" · the index is full: search a smaller folder");
        }
    }
    text
}

/// The rows of a view (trash, recents): only the shown ones are built, the
/// selected one in a rounded box when there is room, a scrollbar when
/// they do not fit. Returns the first shown row and the rows per page.
fn draw_rows(
    frame: &mut Frame,
    area: Rect,
    len: usize,
    selected: usize,
    mut offset: usize,
    mut row: impl FnMut(usize, usize) -> Vec<Span<'static>>,
) -> (usize, usize) {
    let h = usize::from(area.height);
    let flat = Look::current() == Look::Flat;
    let boxed = !flat && h >= 8;
    let rows_fit = if boxed { h - 2 } else { h };
    if selected < offset {
        offset = selected;
    } else if selected >= offset + rows_fit {
        offset = selected + 1 - rows_fit;
    }
    offset = offset.min(len.saturating_sub(rows_fit));
    let scrollbar = len > rows_fit;
    let w = usize::from(area.width) - usize::from(scrollbar);
    let mut lines = Vec::with_capacity(h);
    let end = (offset + rows_fit).min(len);
    for i in offset..end {
        if i == selected && boxed {
            let border = fg(Role::Border);
            let bar = "─".repeat(w.saturating_sub(2));
            lines.push(Line::styled(format!("╭{bar}╮"), border));
            let mut spans = vec![Span::styled("│", border)];
            spans.extend(row(i, w - 2));
            spans.push(Span::styled("│", border));
            lines.push(Line::from(spans));
            lines.push(Line::styled(format!("╰{bar}╯"), border));
        } else {
            let mut spans = vec![Span::raw(" ")];
            spans.extend(row(i, w - 2));
            spans.push(Span::raw(" "));
            lines.push(plain_row(spans, i == selected, flat));
        }
    }
    frame.render_widget(Paragraph::new(lines), area);
    if scrollbar {
        let bar = Rect {
            x: area.x + area.width - 1,
            width: 1,
            ..area
        };
        draw_scrollbar(frame, bar, offset, len);
    }
    (offset, rows_fit)
}

/// A row without a box. Selected: a full-width bar; in the flat look with
/// an accent edge on the left, and its plain text (the name) also takes the
/// accent color, while dim and colored parts keep theirs. Not in the light theme: its accent on its
/// bar (256 colors 25 on 252) has a contrast of only 4.2.
fn plain_row(spans: Vec<Span<'static>>, selected: bool, flat: bool) -> Line<'static> {
    if !selected {
        return Line::from(spans);
    }
    let mut spans = spans;
    if flat && spans.first().is_some_and(|s| s.content == " ") {
        spans[0] = Span::styled("▎", accent());
    }
    let spans = if flat && theme::Theme::current() != theme::Theme::Light {
        spans
            .into_iter()
            .map(|s| {
                let plain = s.style.fg.is_none() && !s.style.add_modifier.contains(Modifier::DIM);
                if plain && !s.content.trim().is_empty() {
                    let style = s.style.patch(accent());
                    Span::styled(s.content, style)
                } else {
                    s
                }
            })
            .collect()
    } else {
        spans
    };
    Line::from(spans).style(theme::highlight())
}

/// A text cell of exactly `width` cells (cut with `…`, padded).
fn cell(text: &str, width: usize) -> String {
    let shown = fit(text, width.saturating_sub(1));
    let pad = width.saturating_sub(Span::raw(shown.as_str()).width());
    format!("{shown}{}", " ".repeat(pad))
}

/// `path` cut from the left (the end says the most), as a `width` cell.
fn folder_cell(path: &str, width: usize) -> String {
    let room = width.saturating_sub(1).min(usize::from(u16::MAX)) as u16;
    cell(clip_left(path, room).trim_start(), width)
}

/// Icon, name, folder, last use and size of a recent file, exactly `w`
/// cells wide. A path that is gone is dimmed; one without an answer yet
/// shows `…` as its size.
fn recent_row(r: &RecentRow, w: usize, now: i64, screen: u16) -> Vec<Span<'static>> {
    let kind = r.here.known().map(|(k, _)| k);
    let (icon, icon_style) = match kind {
        Some(Kind::Dir) => (icon(Kind::Dir), fg(Role::Dir).bold()),
        Some(Kind::Symlink) => (icon(Kind::Symlink), fg(Role::Link)),
        Some(Kind::File) => (icon(Kind::File), dim()),
        Some(Kind::Other) => (icon(Kind::Other), fg(Role::Special)),
        None => ("  ", dim()),
    };
    let gone = r.here == Here::Gone;
    let size_w = if w >= 50 && screen >= NAME_ONLY {
        11
    } else {
        0
    };
    let date_w = if w >= 72 && screen >= prefs::WIDE {
        14
    } else {
        0
    };
    let rest = w.saturating_sub(4 + size_w + date_w);
    let (name_w, from_w) = if w >= 60 {
        let n = rest * 2 / 5;
        (n, rest - n)
    } else {
        (rest, 0)
    };
    let bytes = |p: &std::path::Path| display_name(p.as_os_str().as_encoded_bytes());
    let mut name = r
        .path
        .file_name()
        .map_or_else(String::new, |n| bytes(n.as_ref()));
    let boxed = Look::current() == Look::Boxed;
    if kind == Some(Kind::Dir) && boxed {
        name.push('/');
    }
    let name_style = match kind {
        _ if gone => dim().add_modifier(Modifier::CROSSED_OUT),
        None => Style::new(),
        Some(Kind::Dir) if boxed => Style::new().bold(),
        Some(_) => Style::new(),
    };
    let mut spans = vec![
        Span::raw("  "),
        Span::styled(icon, icon_style),
        Span::styled(cell(&name, name_w), name_style),
    ];
    if from_w > 0 {
        let folder = r.path.parent().map_or_else(String::new, bytes);
        spans.push(Span::styled(folder_cell(&folder, from_w), dim()));
    }
    if date_w > 0 {
        let text = r.when.map_or_else(|| "—".to_owned(), |s| when(s, now));
        spans.push(Span::styled(format!("{text:>w$}", w = date_w - 1), dim()));
        spans.push(Span::raw(" "));
    }
    if size_w > 0 {
        let text = match r.here {
            Here::Is(Kind::Dir, _) => "folder".to_owned(),
            Here::Is(Kind::File, size) => format_size(size),
            Here::Is(Kind::Symlink, _) => "link".to_owned(),
            Here::Is(Kind::Other, _) => String::new(),
            Here::Gone => "gone".to_owned(),
            Here::Unread | Here::Asked(_) => "…".to_owned(),
        };
        spans.push(Span::styled(format!("{text:>w$}", w = size_w), dim()));
    }
    let used = spans_width(&spans);
    spans.push(Span::raw(" ".repeat(w.saturating_sub(used))));
    spans
}

/// Mark, icon, name, origin folder, deletion date and size, exactly `w`
/// cells wide.
fn trash_row(v: &TrashView, i: usize, w: usize, screen: u16) -> Vec<Span<'static>> {
    let r = &v.rows[i];
    let (icon, icon_style) = match r.kind {
        Kind::Dir => (icon(Kind::Dir), fg(Role::Dir).bold()),
        Kind::Symlink => (icon(Kind::Symlink), fg(Role::Link)),
        Kind::File => (icon(Kind::File), dim()),
        Kind::Other => (icon(Kind::Other), fg(Role::Special)),
    };
    let (mark, mark_style) = if r.marked {
        ("● ", fg(Role::Mark).bold())
    } else {
        ("  ", dim())
    };
    let size_w = if w >= 50 && screen >= NAME_ONLY {
        11
    } else {
        0
    };
    let date_w = if w >= 72 && screen >= prefs::WIDE {
        18
    } else {
        0
    };
    let rest = w.saturating_sub(4 + size_w + date_w);
    let (name_w, from_w) = if w >= 60 {
        let n = rest * 2 / 5;
        (n, rest - n)
    } else {
        (rest, 0)
    };
    let boxed = Look::current() == Look::Boxed;
    let mut name = display_name(&r.name);
    if r.kind == Kind::Dir && boxed {
        name.push('/');
    }
    let name_style = if r.kind == Kind::Dir && boxed {
        Style::new().bold()
    } else {
        Style::new()
    };
    let mut spans = vec![
        Span::styled(mark, mark_style),
        Span::styled(icon, icon_style),
        Span::styled(cell(&name, name_w), name_style),
    ];
    if from_w > 0 {
        let (text, style) = match &r.info {
            Info::Known(o) => (
                o.path.parent().map_or_else(String::new, |p| {
                    display_name(p.as_os_str().as_encoded_bytes())
                }),
                dim(),
            ),
            Info::Unknown(_) => ("unknown origin".to_owned(), fg(Role::Danger).italic()),
            Info::Unread => ("…".to_owned(), dim()),
        };
        spans.push(Span::styled(folder_cell(&text, from_w), style));
    }
    if date_w > 0 {
        let text = match &r.info {
            Info::Known(o) => o.deleted.clone().unwrap_or_else(|| "—".to_owned()),
            _ => String::new(),
        };
        spans.push(Span::styled(format!("{text:>w$}", w = date_w - 1), dim()));
        spans.push(Span::raw(" "));
    }
    if size_w > 0 {
        let text = match (r.kind, r.stat) {
            (Kind::Dir, Some(_)) => "folder".to_owned(),
            (Kind::File, Some((_, _, size))) => format_size(size),
            (_, None) => "gone".to_owned(),
            _ => String::new(),
        };
        spans.push(Span::styled(format!("{text:>w$}", w = size_w), dim()));
    }
    let used = spans_width(&spans);
    spans.push(Span::raw(" ".repeat(w.saturating_sub(used))));
    spans
}

/// Indent, arrow, icon, name, then size or item count and date, exactly
/// `w` cells wide.
fn row_spans(l: &Listing, i: usize, w: usize, c: &Cols, now: i64) -> Vec<Span<'static>> {
    let r = &l.rows[i];
    let meta = r.meta.unwrap_or_default();
    let indent = "  ".repeat(usize::from(r.depth));
    let (mut arrow, icon, icon_style) = match r.entry.kind {
        Kind::Dir if r.open.is_some() => (
            "▾ ",
            icons::folder(&r.entry.name, true),
            fg(Role::Dir).bold(),
        ),
        Kind::Dir => (
            "› ",
            icons::folder(&r.entry.name, false),
            fg(Role::Dir).bold(),
        ),
        Kind::Symlink => ("  ", icon(Kind::Symlink), fg(Role::Link)),
        Kind::File => {
            // The sort only once read: the execute bit must be known.
            let sort = match r.meta {
                Some(m) if m.ok => file_kind::of(&r.entry.name, m.exec),
                _ => FileKind::Plain,
            };
            let (icon, style) = file_icon(sort);
            ("  ", icon, style)
        }
        Kind::Other => ("  ", icon(Kind::Other), fg(Role::Special)),
    };
    let mut arrow_style = dim();
    if r.marked {
        (arrow, arrow_style) = ("● ", fg(Role::Mark).bold());
    }
    let right_w = c.size + c.date;
    let name_w = w.saturating_sub(indent.len() + 4 + right_w + 1);
    // The flat look marks folders by arrow and icon only (no `/`, not bold).
    let boxed = Look::current() == Look::Boxed;
    let mut name = display_name(&r.entry.name);
    if r.entry.kind == Kind::Dir && boxed {
        name.push('/');
    }
    let name_style = match r.entry.kind {
        _ if r.meta.is_some() && !meta.ok => dim().add_modifier(Modifier::CROSSED_OUT),
        Kind::Dir if boxed => Style::new().bold(),
        _ => Style::new(),
    };
    let shown = fit(&name, name_w);
    let pad = name_w.saturating_sub(Span::raw(shown.as_str()).width());
    let mut spans = vec![
        Span::raw(indent),
        Span::styled(arrow, arrow_style),
        Span::styled(icon, icon_style),
        Span::styled(shown, name_style),
        Span::raw(" ".repeat(pad + 1)),
    ];
    if c.size > 0 {
        let text = match r.entry.kind {
            Kind::Dir => match meta.items {
                Some(0) => "Empty".to_owned(),
                Some(n) if n >= COUNT_LIMIT => format!("{}+ items", group(n)),
                Some(n) => count(n, "item", "items"),
                None if r.counted => "no access".to_owned(),
                None => "…".to_owned(),
            },
            Kind::File if meta.ok => format_size(meta.size),
            _ => String::new(),
        };
        // Files: bigger is brighter (dim below 1 MiB, red from 10 GiB).
        let style = if r.entry.kind == Kind::File && meta.ok {
            size_style(meta.size)
        } else {
            dim()
        };
        spans.push(Span::styled(format!("{text:>w$}", w = c.size), style));
    }
    if c.date > 0 {
        let text = if meta.ok {
            when(meta.mtime, now)
        } else {
            String::new()
        };
        spans.push(Span::styled(format!("{text:>w$}", w = c.date), dim()));
    }
    let used = spans_width(&spans);
    spans.push(Span::raw(" ".repeat(w.saturating_sub(used))));
    spans
}

/// The bottom bar; returns where its key hints are, when a click on them
/// may act (not in a prompt, a filter, a field or while a job runs).
fn draw_status(frame: &mut Frame, area: Rect, f: &Files, x: &Extra) -> Vec<BarHit> {
    let full = usize::from(area.width);
    let badge = (x.dry_run && full > 12)
        .then(|| Span::styled(" DRY-RUN ", theme::badge(theme::role(Role::Warn))));
    let w = full.saturating_sub(badge.as_ref().map_or(0, |b| b.width() + 1));
    if let Some(job) = x.job {
        let mut spans = job_status(job, w);
        if !job.cancelling() {
            let keys = hints(
                &[("Esc", "stop")],
                w.saturating_sub(spans_width(&spans) + 2),
                false,
            );
            let gap = w
                .saturating_sub(spans_width(&spans) + spans_width(&keys))
                .max(1);
            spans.push(Span::raw(" ".repeat(gap)));
            spans.extend(keys);
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        draw_badge(frame, area, badge);
        return Vec::new();
    }
    if x.dialog {
        frame.render_widget(Clear, area);
        draw_badge(frame, area, badge);
        return Vec::new();
    }
    if let Some(p) = &f.prompt {
        draw_prompt(frame, area, p, w);
        draw_badge(frame, area, badge);
        return Vec::new();
    }
    if let Some(b) = &f.many {
        draw_many_prompt(frame, area, b, w);
        draw_badge(frame, area, badge);
        return Vec::new();
    }
    let marked = match (&f.trash, f.in_view()) {
        (Some(v), _) => v.marked(),
        (None, true) => 0,
        (None, false) => f.marked(),
    };
    let finding = f.find.as_ref().filter(|v| v.typing);
    let left: Vec<Span> = if let Some(v) = finding {
        let name = v
            .base
            .file_name()
            .map_or_else(|| "/".to_owned(), |n| display_name(n.as_encoded_bytes()));
        vec![
            Span::styled(format!(" Find in {}: ", fit(&name, 24)), accent()),
            Span::raw(display_name(v.text.as_bytes())),
            Span::styled("▏", accent()),
        ]
    } else if f.searching {
        vec![
            Span::styled(" / ", accent()),
            Span::raw(f.filter.clone()),
            Span::styled("▏", accent()),
        ]
    } else if f.busy() {
        vec![Span::styled(
            format!(" Sorting by {}…", f.sorting.order.label()),
            dim(),
        )]
    } else if let Some(m) = &f.message {
        vec![Span::raw(format!(" {}", fit(m, w.saturating_sub(2))))]
    } else if let Some(v) = &f.find {
        vec![Span::styled(
            fit(&find_status(v), w.saturating_sub(2)),
            dim(),
        )]
    } else if let Some(c) = f.clip.as_ref().filter(|_| !f.in_view()) {
        clip_status(c, marked, w)
    } else if marked > 0 {
        vec![Span::styled(
            format!(" {} marked", group(marked as u64)),
            fg(Role::Mark).bold(),
        )]
    } else if !f.filter.is_empty() {
        vec![Span::styled(format!(" filter: {}", f.filter), accent())]
    } else if f.listing.is_some() && !f.in_view() && w >= 100 {
        folder_status(f)
    } else {
        Vec::new()
    };
    let keys: &[(&str, &str)] = if finding.is_some() {
        &[("Enter", "to the hits"), ("Esc", "close")]
    } else if f.searching {
        &[("Enter", "done"), ("Esc", "clear")]
    } else if f.trash.is_some() {
        &[
            ("R", "restore"),
            ("D", "delete"),
            ("E", "empty"),
            ("C", "clean"),
            ("T", "back"),
            ("?", "help"),
            ("q", "quit"),
        ]
    } else if f.devices_view.is_some() {
        &[
            ("Enter", "open"),
            ("y", "copy path"),
            ("V", "back"),
            ("?", "help"),
            ("q", "quit"),
        ]
    } else if f.pinned.is_some() {
        &[
            ("Enter", "open"),
            ("P", "unpin"),
            ("'", "back"),
            ("?", "help"),
            ("q", "quit"),
        ]
    } else if f.settings.as_ref().is_some_and(|s| s.keys.is_some()) {
        &[
            ("Enter", "new key"),
            ("Backspace", "default"),
            ("Esc", "back"),
            ("?", "help"),
            ("q", "quit"),
        ]
    } else if f.settings.as_ref().is_some_and(|s| s.field.is_some()) {
        &[("Enter", "save"), ("Esc", "cancel")]
    } else if f.settings.is_some() {
        &[
            ("Enter", "next value"),
            ("←", "previous"),
            (",", "back"),
            ("?", "help"),
            ("q", "quit"),
        ]
    } else if f.recents.is_some() {
        &[
            ("Enter", "show"),
            ("o", "open"),
            ("y", "copy path"),
            ("H", "back"),
            ("?", "help"),
            ("q", "quit"),
        ]
    } else if f.find.is_some() {
        &[
            ("Enter", "show"),
            ("o", "open"),
            ("f", "edit"),
            ("F", "index again"),
            ("C  M", "copy / cut"),
            ("Esc", "back"),
            ("?", "help"),
            ("q", "quit"),
        ]
    } else {
        &[
            ("?", "help"),
            ("Tab", "storage"),
            (",", "settings"),
            ("→", "open"),
            ("/", "filter"),
            ("s", "sort"),
            ("q", "quit"),
        ]
    };
    let left_w = spans_width(&left);
    let (keys, shown) = fit_hints(keys, w.saturating_sub(left_w + 2));
    let gap = w.saturating_sub(left_w + spans_width(&shown));
    // Where each hint (key cap and label) is, for a click.
    let typing = finding.is_some()
        || f.searching
        || f.settings.as_ref().is_some_and(|s| {
            s.field.is_some()
                || s.keys
                    .as_ref()
                    .is_some_and(|k| k.state != crate::files::views::keys::State::List)
        });
    let mut bar = Vec::new();
    let mut at = area.x + (left_w + gap) as u16;
    for (pair, (key, _)) in shown.chunks(2).zip(&keys) {
        let cap = pair[0].width() as u16;
        let label = pair.get(1).map_or(0, |s| s.width() as u16);
        if !typing {
            // The two spaces after the label belong to no hint.
            bar.push(BarHit {
                y: area.y,
                x: at..at + (cap + label).saturating_sub(2),
                key: (*key).to_owned(),
            });
        }
        at += cap + label;
    }
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(gap)));
    spans.extend(shown);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    draw_badge(frame, area, badge);
    bar
}

/// The hints of `keys` that fit in `room` cells, with their spans: when
/// they do not all fit, `q quit` goes first, then the others from the end;
/// `?` help and `,` settings stay longest.
fn fit_hints<'a>(
    keys: &[(&'a str, &'a str)],
    room: usize,
) -> (Vec<(&'a str, &'a str)>, Vec<Span<'static>>) {
    let mut keep = keys.to_vec();
    loop {
        let spans = hints_in(Group::Files, &keep, usize::MAX, false);
        if spans_width(&spans) <= room {
            return (keep, spans);
        }
        let last = keep
            .iter()
            .position(|k| k.0 == "q")
            .or_else(|| keep.iter().rposition(|k| !matches!(k.0, "?" | ",")));
        match last {
            Some(i) => {
                keep.remove(i);
            }
            None => break,
        }
    }
    let spans = hints_in(Group::Files, &keep, room, false);
    keep.truncate(spans.len() / 2);
    (keep, spans)
}

/// The left of the status bar in a folder (wide screens): how many entries
/// are shown and the free space of the disk they are on.
fn folder_status(f: &Files) -> Vec<Span<'static>> {
    let mut text = format!(" {}", count(f.view.len() as u64, "item", "items"));
    let disk = f
        .devices
        .list
        .iter()
        .filter(|d| f.path.starts_with(&d.mount_point))
        .max_by_key(|d| d.mount_point.as_os_str().len());
    if let Some(d) = disk {
        text.push_str(&format!(" · {} free", format_size(d.free)));
    }
    vec![Span::styled(text, dim())]
}

/// The prompt of renaming many items: ` Rename 5: find abc → replace with xyz▏`.
fn draw_many_prompt(frame: &mut Frame, area: Rect, b: &crate::files::rename_many::Batch, w: usize) {
    use crate::files::rename_many::Field;
    let right: Vec<Span> = match &b.error {
        Some(e) => vec![Span::styled(
            format!(" {} ", fit(e, w / 2)),
            fg(Role::Danger).bold(),
        )],
        None => hints(
            &[("Tab", "next"), ("Enter", "preview"), ("Esc", "cancel")],
            w / 2,
            false,
        ),
    };
    let label = format!(" Rename {}: ", group(b.names.len() as u64));
    let field = |text: &str, on: bool| {
        let mut s = vec![Span::styled(
            display_name(text.as_bytes()),
            Style::new().bold(),
        )];
        if on {
            s.push(Span::styled("▏", accent()));
        }
        s
    };
    let mut spans = vec![Span::styled(label, accent()), Span::styled("find ", dim())];
    spans.extend(field(&b.find, b.field == Field::Find));
    spans.push(Span::styled(" → replace with ", dim()));
    spans.extend(field(&b.replace, b.field == Field::Replace));
    // Long text: keep its end, where the typing happens.
    let room = w.saturating_sub(spans_width(&right) + 1);
    while spans_width(&spans) > room && spans.len() > 1 {
        let first = &mut spans[0];
        let mut text: String = first.content.to_string();
        if text.is_empty() {
            spans.remove(0);
            continue;
        }
        text.remove(0);
        first.content = text.into();
    }
    let gap = w.saturating_sub(spans_width(&spans) + spans_width(&right));
    spans.push(Span::raw(" ".repeat(gap)));
    spans.extend(right);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The name prompt in the status bar: label, typed text, then the
/// problem with the last Enter or the keys.
fn draw_prompt(frame: &mut Frame, area: Rect, p: &Prompt, w: usize) {
    let label = match p.kind {
        EditKind::Rename => " Rename to: ".to_owned(),
        EditKind::NewFolder => " New folder: ".to_owned(),
        EditKind::NewFile => " New file: ".to_owned(),
    };
    let right: Vec<Span> = match &p.error {
        Some(e) => vec![Span::styled(
            format!(" {} ", fit(e, w / 2)),
            fg(Role::Danger).bold(),
        )],
        None => hints(&[("Enter", "ok"), ("Esc", "cancel")], w / 2, false),
    };
    let room = w.saturating_sub(label.chars().count() + spans_width(&right) + 2);
    // Long names: show their end, where the typing happens.
    let text = display_name(p.text.as_bytes());
    let shown: String = {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut width = 0;
        for c in chars.iter().rev() {
            let cw = Span::raw(c.to_string()).width();
            if width + cw > room {
                break;
            }
            width += cw;
            out.insert(0, *c);
        }
        out
    };
    let mut spans = vec![
        Span::styled(label, accent()),
        Span::styled(shown, Style::new().bold()),
        Span::styled("▏", accent()),
    ];
    let gap = w.saturating_sub(spans_width(&spans) + spans_width(&right));
    spans.push(Span::raw(" ".repeat(gap)));
    spans.extend(right);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The DRY-RUN badge at the right end of the status bar.
fn draw_badge(frame: &mut Frame, area: Rect, badge: Option<Span<'static>>) {
    if let Some(badge) = badge {
        let bw = badge.width() as u16;
        let tag = Rect {
            x: area.x + area.width - bw,
            width: bw,
            ..area
        };
        frame.render_widget(Clear, tag);
        frame.render_widget(Paragraph::new(Line::from(badge)), tag);
    }
}

const NAV: HelpGroup = (
    "Navigate",
    &[
        ("↑↓  j k", "up / down"),
        ("→ l", "open folder here"),
        ("← h", "close / go up"),
        ("Enter", "show folder / open file"),
        ("Bksp", "parent folder"),
        ("g  G", "top / bottom"),
        ("PgUp PgDn", "page up / down"),
        ("1-9", "home folders"),
    ],
);
const VIEW: HelpGroup = (
    "View",
    &[
        ("s  S", "sort name/size/date, reverse"),
        (".", "hidden on/off"),
        ("/  f", "filter / find below"),
        ("b  p", "sidebar / preview on/off"),
        ("H ' V", "recent, pinned, devices"),
        ("P", "pin / unpin folder"),
        ("I", "properties"),
        ("t", "terminal here"),
    ],
);
const MARK: HelpGroup = (
    "Actions",
    &[
        ("Space", "mark"),
        ("a  i", "all / invert"),
        ("d", "move to the trash"),
        ("D", "delete permanently"),
        ("c  m", "copy / move to..."),
        ("u", "undo trash, rename, move"),
        ("r", "rename (marked: many)"),
        ("n  N", "new folder / file"),
    ],
);
const ACT: HelpGroup = (
    "Other",
    &[
        ("o", "open with the default app"),
        ("y", "copy path"),
        ("A", "analyze this folder"),
        ("T", "trash (R restore, E empty)"),
        ("C  M  v", "copy / cut / paste here"),
        ("q", "quit (Esc only clears)"),
        ("Tab ? ,", "Storage, help, settings"),
    ],
);

/// The clipboard in the status bar (with the marks before it): the
/// longest form that fits in about half of `w`, never cut off.
fn clip_status(c: &crate::files::clip::Clip, marked: usize, w: usize) -> Vec<Span<'static>> {
    let n = group(c.items.len() as u64);
    let to = c.verb();
    let short = if to == "move" { "cut" } else { "copy" };
    let room = (w / 2).max(w.saturating_sub(40));
    let forms = [
        format!(
            " clipboard: {n} to {to} · {} pastes here",
            crate::core::keys::show(Group::Files, "v")
        ),
        format!(" clipboard: {n} to {to}"),
        format!(" clip: {n} {short}"),
    ];
    let mut spans = Vec::new();
    if marked > 0 {
        let m = format!(" {} marked ·", group(marked as u64));
        if m.chars().count() + forms[2].chars().count() <= room {
            spans.push(Span::styled(m, fg(Role::Mark).bold()));
        }
    }
    let used: usize = spans_width(&spans);
    if let Some(text) = forms.into_iter().find(|t| used + t.chars().count() <= room) {
        spans.push(Span::styled(text, accent()));
    }
    spans
}

/// Full-screen key help: two columns when there is room, like Storage.
fn draw_help(frame: &mut Frame, area: Rect) {
    let two = area.width >= 90;
    let (mut left, right) = if two {
        (
            help_lines_in(Group::Files, &[NAV, VIEW]),
            help_lines_in(Group::Files, &[MARK, ACT]),
        )
    } else {
        (
            help_lines_in(Group::Files, &[NAV, VIEW, MARK, ACT]),
            Vec::new(),
        )
    };
    let close = Line::from(Span::styled("Press any key to close.", dim().italic()));
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(Role::Border))
        .title(Span::styled(" Help: Files ", accent()))
        .padding(Padding::horizontal(1));
    frame.render_widget(Clear, area);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let rows = left.len().max(right.len()) as u16 + 2;
    let body = centered(inner, if two { 86 } else { 44 }, rows);
    if two {
        let [l, r] = Layout::horizontal([Constraint::Length(44), Constraint::Min(0)]).areas(body);
        let mut right = right;
        right.push(Line::from(""));
        right.push(close);
        frame.render_widget(Paragraph::new(left), l);
        frame.render_widget(Paragraph::new(right), r);
    } else {
        left.push(Line::from(""));
        left.push(close);
        frame.render_widget(Paragraph::new(left), body);
    }
}

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// `Dec 10 17:01` within half a year, else `Dec 10  2025` (like `ls -l`).
/// A time in a list: `just now`, `12 min ago`, `5 h ago` (today or less
/// than a day ago), `yesterday`, else the date as [`date`] writes it (also
/// for a time in the future).
fn when(secs: i64, now: i64) -> String {
    if !crate::core::prefs::current().relative_dates {
        return date(secs, now);
    }
    let ago = now - secs;
    match ago {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{} min ago", ago / 60),
        3600..86_400 => format!("{} h ago", ago / 3600),
        86_400..172_800 if same_day(secs, now - 86_400) => "yesterday".to_owned(),
        _ => date(secs, now),
    }
}

/// `a` and `b` fall on the same local calendar day.
fn same_day(a: i64, b: i64) -> bool {
    match (local_time(a), local_time(b)) {
        (Some(x), Some(y)) => (x.tm_year, x.tm_yday) == (y.tm_year, y.tm_yday),
        _ => false,
    }
}

pub(crate) fn date(secs: i64, now: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let Some(tm) = local_time(secs) else {
        return String::new();
    };
    let month = MONTHS[tm.tm_mon.clamp(0, 11) as usize];
    if (now - secs).abs() < 182 * 24 * 3600 {
        format!(
            "{month} {:>2} {:02}:{:02}",
            tm.tm_mday, tm.tm_hour, tm.tm_min
        )
    } else {
        format!("{month} {:>2}  {}", tm.tm_mday, tm.tm_year + 1900)
    }
}

pub(crate) fn local_time(secs: i64) -> Option<libc::tm> {
    let t = secs as libc::time_t;
    // SAFETY: localtime_r only writes to the `tm` we pass; both pointers are
    // valid for the duration of the call.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        (!libc::localtime_r(&t, &mut tm).is_null()).then_some(tm)
    }
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn the_flat_sidebar_puts_free_space_under_a_disk_and_never_a_bare_heading() {
        let t = crate::testdir::TestDir::new();
        t.write("top/a.txt", b"x");
        let mut f = Files::new(
            &t.path("top"),
            crate::files::tree::Sorting::default(),
            false,
        );
        f.devices.list = vec![Disk {
            name: "sdb1".to_owned(),
            mount_point: std::path::PathBuf::from("/data"),
            fstype: "ext4".to_owned(),
            total: 4 << 40,
            used: 2 << 40,
            free: 2 << 40,
        }];
        let text = |lines: &[(Line, Option<Side>)]| -> Vec<String> {
            lines.iter().map(|(l, _)| l.to_string()).collect()
        };
        // Flat: two lines per disk, so a heading alone never shows.
        assert!(device_lines(&f, 22, 3, true, false).is_empty());
        let flat = device_lines(&f, 22, 4, true, false);
        let shown = text(&flat);
        assert_eq!(shown[1], " DEVICES");
        assert!(shown[2].starts_with(" ▪ "), "{shown:?}");
        // Half used: a bar of 12 cells, half full, and the percentage.
        assert_eq!(shown[3], "   ━━━━━━──────  50%");
        // Too narrow for a bar: the free space.
        let narrow = text(&device_lines(&f, 9, 4, true, false));
        assert_eq!(narrow[3], "   2.0 …");
        // Both lines of the disk lead to it.
        assert_eq!(
            (flat[2].1, flat[3].1),
            (Some(Side::Device(0)), Some(Side::Device(0)))
        );
        // Boxed: one line, free space on the right, as before.
        let boxed = device_lines(&f, 22, 3, false, false);
        assert_eq!(boxed.len(), 3);
        assert!(text(&boxed)[2].ends_with("2.0 TiB"), "{:?}", text(&boxed));
    }

    #[test]
    fn recent_times_are_said_in_words_and_older_ones_as_dates() {
        let now = 1_800_000_000;
        assert_eq!(when(now, now), "just now");
        assert_eq!(when(now - 59, now), "just now");
        assert_eq!(when(now - 60, now), "1 min ago");
        assert_eq!(when(now - 3599, now), "59 min ago");
        assert_eq!(when(now - 3600, now), "1 h ago");
        assert_eq!(when(now - 86_399, now), "23 h ago");
        // A day or more: yesterday only for the calendar day before.
        let day = when(now - 86_400, now);
        assert!(
            day == "yesterday" || day == date(now - 86_400, now),
            "{day}"
        );
        assert_eq!(when(now - 3 * 86_400, now), date(now - 3 * 86_400, now));
        // The future (a clock off): the date, never "ago".
        assert_eq!(when(now + 120, now), date(now + 120, now));
        // Every text fits the date column.
        for ago in [0, 59, 60, 3599, 3600, 86_399, 86_400, 200_000, 40_000_000] {
            assert!(when(now - ago, now).chars().count() <= 13, "{ago}");
        }
    }

    #[test]
    fn the_place_shown_is_a_pill_and_the_selected_row_has_an_edge() {
        let t = crate::testdir::TestDir::new();
        t.write("top/a.txt", b"x");
        let mut f = Files::new(
            &t.path("top"),
            crate::files::tree::Sorting::default(),
            false,
        );
        f.devices.list = vec![Disk {
            name: "sdb1".to_owned(),
            mount_point: t.path(""),
            fstype: "ext4".to_owned(),
            total: 4 << 40,
            used: 2 << 40,
            free: 2 << 40,
        }];
        let flat = device_lines(&f, 22, 4, true, false);
        let (pill, plain) = (&flat[2].0, &flat[3].0);
        assert_eq!(pill.style, theme::highlight());
        assert_eq!(pill.width(), 21, "up to the sidebar line");
        assert!(pill.spans.iter().all(|s| s.style.fg == accent().fg));
        assert_eq!(plain.style, Style::new(), "only the disk line");
        // Boxed: no pill.
        let boxed = device_lines(&f, 22, 3, false, false);
        assert_eq!(boxed[2].0.style, Style::new());
        // The selected row of a flat list starts with an accent edge.
        let row = plain_row(vec![Span::raw(" "), Span::raw("name")], true, true);
        assert_eq!(row.spans[0].content, "▎");
        let row = plain_row(vec![Span::raw(" "), Span::raw("name")], true, false);
        assert_eq!(row.spans[0].content, " ");
        let row = plain_row(vec![Span::raw(" "), Span::raw("name")], false, true);
        assert_eq!(row.spans[0].content, " ");
    }
}

#[cfg(test)]
mod clip_tests {
    use super::*;
    use crate::core::delete::Stamp;
    use crate::core::log::Action;
    use crate::files::clip::Clip;

    #[test]
    fn the_clipboard_line_fits_and_is_never_cut() {
        let stamp = Stamp {
            dev: 1,
            ino: 2,
            size: 3,
            mtime: (0, 0),
            dir: false,
        };
        let clip = Clip {
            action: Action::Move,
            items: vec![("/a".into(), stamp); 3],
        };
        let text = |marked, w| {
            clip_status(&clip, marked, w)
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        assert_eq!(text(0, 120), " clipboard: 3 to move · v pastes here");
        assert_eq!(
            text(2, 120),
            " 2 marked · clipboard: 3 to move · v pastes here"
        );
        assert_eq!(text(0, 50), " clipboard: 3 to move");
        assert_eq!(text(0, 30), " clip: 3 cut");
        for w in 0..200 {
            for marked in [0, 5, 12_345] {
                let t = text(marked, w);
                assert!(
                    t.chars().count() <= (w / 2).max(w.saturating_sub(40)),
                    "{w}: {t}"
                );
                let whole = [
                    " clipboard: 3 to move · v pastes here",
                    " clipboard: 3 to move",
                    " clip: 3 cut",
                ];
                assert!(
                    t.is_empty() || whole.iter().any(|f| t.ends_with(f)),
                    "{w}: {t}"
                );
            }
        }
    }
}
