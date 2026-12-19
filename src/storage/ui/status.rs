//! Status bar: key hints, scan state and running actions.

use std::sync::atomic::Ordering::Relaxed;

use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};

use crate::app::{App, DiskList};
use crate::core::log::Action;
use crate::core::theme;
use crate::storage::actions::Running;
use crate::storage::browser::Browser;
use crate::ui::*;
/// Draws the bar; returns where its key hints are (for a click).
pub(crate) fn draw_status(frame: &mut Frame, area: Rect, app: &App) -> Vec<crate::files::BarHit> {
    let w = usize::from(area.width);
    let badge = (app.dry_run && w > 12)
        .then(|| Span::styled(" DRY-RUN ", theme::badge(theme::role(Role::Warn))));
    let room = w.saturating_sub(badge.as_ref().map_or(0, |b| b.width() + 1));
    let (left, keys): (Vec<Span>, Vec<(&str, &str)>) = if let Some(job) = &app.running {
        let stop: &[(&str, &str)] = if job.cancelling() {
            &[]
        } else {
            &[("Esc", "stop")]
        };
        (job_status(job, room), stop.to_vec())
    } else if app.help {
        (
            vec![Span::styled(" Help", accent())],
            vec![("any key", "close")],
        )
    } else if app.dialog.is_some() {
        (vec![], vec![])
    } else if let Some(b) = &app.browser {
        browser_status(b, app.from_disks)
    } else {
        disks_status(&app.disks)
    };
    let left_w = spans_width(&left);
    let mut spans = left;
    let default_keys = keys;
    let keys = hints_in(
        crate::core::keys::Group::Storage,
        &default_keys,
        room.saturating_sub(left_w + 2),
        false,
    );
    let keys_w = spans_width(&keys);
    let mut hits = Vec::new();
    if keys_w > 0 {
        let gap = room.saturating_sub(left_w + keys_w).max(1);
        let x = area.x + (left_w + gap) as u16;
        hits = hint_hits(&default_keys, &keys, x, area.y);
        spans.push(Span::raw(" ".repeat(gap)));
        spans.extend(keys);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    if let Some(badge) = badge {
        let bw = badge.width() as u16;
        let tag = Rect {
            x: area.x + area.width - bw,
            width: bw,
            ..area
        };
        frame.render_widget(Clear, tag);
        frame.render_widget(Paragraph::new(Line::from(badge)), tag);
        // The badge covers what was under it.
        hits.retain(|h| h.x.end <= tag.x);
    }
    hits
}

pub(crate) fn browser_status(
    b: &Browser,
    from_disks: bool,
) -> (Vec<Span<'static>>, Vec<(&'static str, &'static str)>) {
    let back = if from_disks { "back" } else { "quit" };
    if b.searching {
        let left = vec![
            Span::styled(" Search: ", accent()),
            Span::raw(display_name(b.filter.as_bytes())),
            Span::styled("▏", accent()),
        ];
        return (left, vec![("Enter", "done"), ("Esc", "clear")]);
    }
    let mut left = Vec::new();
    if let Some(msg) = &b.message {
        left.push(Span::styled(format!(" {msg}"), accent()));
    } else {
        let p = &b.job.progress;
        if let Some((dir, job)) = &b.rescan {
            let name = b.job.lock().name(*dir).to_vec();
            left.push(Span::styled(
                format!(" {} ", spinner(job.elapsed())),
                accent(),
            ));
            left.push(Span::raw(format!(
                "Scanning {} again · {} · Esc stops",
                display_name(&name),
                count(job.progress.items.load(Relaxed), "item", "items")
            )));
        } else if b.job.running() {
            left.push(Span::styled(
                format!(" {} ", spinner(b.job.elapsed())),
                accent(),
            ));
            left.push(Span::raw(format!(
                "Scanning {} · {}",
                count(p.items.load(Relaxed), "item", "items"),
                format_size(p.bytes.load(Relaxed))
            )));
        } else {
            left.push(Span::styled(" ✓ ", fg(Role::Ok).bold()));
            left.push(Span::styled(
                format!("done in {:.2} s", b.job.elapsed().as_secs_f64()),
                dim(),
            ));
        }
        let errors = p.errors.load(Relaxed);
        if errors > 0 {
            left.push(Span::styled(
                format!(" · {} without access", group(errors)),
                fg(Role::Warn),
            ));
        }
    }
    if !b.marks.is_empty() {
        let (n, size) = b.marked_total();
        left.push(Span::styled(
            format!(" · ● {n} marked ({})", format_size(size)),
            fg(Role::Mark).bold(),
        ));
    }
    // `?`, `Tab` and `q` first: on a narrow screen the hints at the end go.
    let keys = vec![
        ("?", "help"),
        ("Tab", "files"),
        ("q", back),
        (",", "settings"),
        ("Space", "mark"),
        ("d", "trash"),
        ("m", "move"),
        ("c", "copy"),
        ("x", "clean up"),
        ("/", "search"),
        ("s", "sort"),
    ];
    (left, keys)
}

pub(crate) fn disks_status(
    d: &DiskList,
) -> (Vec<Span<'static>>, Vec<(&'static str, &'static str)>) {
    let left = match &d.message {
        Some(msg) => vec![Span::styled(format!(" {msg}"), fg(Role::Warn))],
        None => vec![],
    };
    let keys = vec![
        ("?", "help"),
        ("Tab", "files"),
        ("q", "quit"),
        (",", "settings"),
        ("Enter", "scan"),
        ("↑↓", "select"),
        ("x", "clean up"),
    ];
    (left, keys)
}

/// Progress of a running delete/move/copy: phase, bar, numbers.
pub(crate) fn job_status(job: &Running, room: usize) -> Vec<Span<'static>> {
    use crate::core::delete::phase;
    let p = &job.progress;
    let bar_w = match room {
        r if r >= 110 => 24,
        r if r >= 80 => 16,
        r if r >= 50 => 10,
        _ => 0,
    };
    let (label, pct, detail) = match job.action {
        Action::Trash | Action::Delete | Action::Restore | Action::Empty => {
            let done = p.done_items.load(Relaxed);
            let label = match job.action {
                Action::Trash => "To the trash",
                Action::Restore => "Restoring",
                _ => "Deleting",
            };
            (
                label,
                percent(done, job.total as u64),
                format!(
                    "{done}/{} items · {} entries removed",
                    job.total,
                    group(p.removed_entries.load(Relaxed))
                ),
            )
        }
        Action::Move | Action::Copy => {
            let total = p.bytes_total.load(Relaxed);
            let (label, done) = match p.phase.load(Relaxed) {
                phase::VERIFY => ("Verifying", p.bytes_verified.load(Relaxed)),
                phase::REMOVE => ("Removing original", total),
                phase::START => ("Preparing", 0),
                _ if job.action == Action::Move => ("Moving", p.bytes_done.load(Relaxed)),
                _ => ("Copying", p.bytes_done.load(Relaxed)),
            };
            let secs = job.started.elapsed().as_secs_f64().max(0.001);
            // Copy and compare both read every byte: count both for speed/ETA.
            let work = p.bytes_done.load(Relaxed) + p.bytes_verified.load(Relaxed);
            let speed = work as f64 / secs;
            let left = (2 * total).saturating_sub(work) as f64 / speed.max(1.0);
            (
                label,
                percent(done, total.max(1)),
                format!(
                    "{} / {} · {}/s · {} left",
                    format_size(done),
                    format_size(total),
                    format_size(speed as u64),
                    duration(left)
                ),
            )
        }
    };
    let mut spans = vec![
        Span::styled(format!(" {} ", spinner(job.started.elapsed())), accent()),
        Span::styled(format!("{label} "), accent()),
    ];
    if bar_w > 0 {
        spans.push(bar(pct, bar_w, theme::role(Role::Accent)));
    }
    spans.push(Span::raw(format!(" {pct:>3.0}%  ")));
    spans.push(Span::styled(detail, dim()));
    if job.cancelling() {
        spans.push(Span::styled("  stopping...", fg(Role::Warn)));
    }
    spans
}
