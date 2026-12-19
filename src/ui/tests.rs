use super::*;
use crate::core::mounts::Disk;
use crate::storage::actions::Dialog;
use crate::storage::browser::ScanJob;
use crate::storage::scan::Options;
use crate::storage::tree::{Kind, flag};
use crate::storage::tree::{NewNode, ROOT, Tree};
use ratatui::{Terminal, backend::TestBackend};
use std::path::PathBuf;

#[test]
fn decimal_units_count_in_thousands_and_size_colors_can_be_off() {
    use crate::core::prefs::{self, Prefs, Units};
    assert_eq!(format_size(1536), "1.5 KiB");
    prefs::set_current(Prefs {
        units: Units::Decimal,
        size_colors: false,
        ..Prefs::default()
    });
    assert_eq!(format_size(999), "999 B");
    assert_eq!(format_size(1500), "1.5 kB");
    assert_eq!(format_size(2_000_000_000), "2.0 GB");
    assert_eq!(size_style(20 << 30), ratatui::style::Style::new());
    prefs::set_current(Prefs::default());
    assert_ne!(size_style(20 << 30), ratatui::style::Style::new());
}

#[test]
fn a_line_bar_is_its_width_and_rounds_to_half_cells() {
    use ratatui::style::Color;
    let text = |pct| {
        line_bar(pct, 10, Color::Green)
            .iter()
            .map(|s| s.content.to_string())
            .collect::<String>()
    };
    assert_eq!(text(0.0), "──────────");
    assert_eq!(text(50.0), "━━━━━─────");
    assert_eq!(text(55.0), "━━━━━╸────");
    assert_eq!(text(100.0), "━━━━━━━━━━");
    assert_eq!(text(250.0), "━━━━━━━━━━");
    for pct in [0.0, 3.0, 49.0, 97.0, 100.0] {
        assert_eq!(
            ratatui::text::Line::from(line_bar(pct, 7, Color::Green)).width(),
            7
        );
    }
}

#[test]
fn sizes() {
    assert_eq!(format_size(0), "0 B");
    assert_eq!(format_size(1023), "1023 B");
    assert_eq!(format_size(1536), "1.5 KiB");
    assert_eq!(format_size(5 * 1024 * 1024 * 1024), "5.0 GiB");
}

#[test]
fn singular_and_plural() {
    assert_eq!(count(1, "item", "items"), "1 item");
    assert_eq!(count(0, "item", "items"), "0 items");
    assert_eq!(count(1234, "item", "items"), "1,234 items");
}

#[test]
fn grouping() {
    assert_eq!(group(0), "0");
    assert_eq!(group(999), "999");
    assert_eq!(group(1000), "1,000");
    assert_eq!(group(1234567), "1,234,567");
}

#[test]
fn names_are_sanitized() {
    assert_eq!(display_name(b"a\x1b[31mb\n"), "a?[31mb?");
    assert_eq!(display_name(b"bad\xffutf8"), "bad\u{fffd}utf8");
    assert_eq!(display_name("日本語.txt".as_bytes()), "日本語.txt");
}

#[test]
fn long_paths_keep_their_end() {
    assert_eq!(clip_left("/a/b", 10), " /a/b");
    let clipped = clip_left("/home/user/very/long/path/target", 14);
    assert_eq!(clipped, " …/path/target");
    assert!(Line::from(clipped.as_str()).width() <= 14);
    let cjk = clip_left("/日本語/ファイル", 8);
    assert!(Line::from(cjk.as_str()).width() <= 8, "{cjk}");
    assert!(cjk.ends_with("イル"), "{cjk}");
    assert_eq!(clip_left("/x", 0), " …");
}

#[test]
fn fit_respects_wide_characters() {
    assert_eq!(fit("abc", 5), "abc");
    assert_eq!(fit("abcdef", 4), "abc…");
    let f = fit("日本語のファイル", 7);
    assert!(Span::raw(f.as_str()).width() <= 7, "{f}");
    assert_eq!(fit("abc", 0), "");
}

#[test]
fn breadcrumbs_fit_and_keep_the_last_part() {
    let text = |s: Vec<Span>| s.iter().map(|s| s.content.to_string()).collect::<String>();
    assert_eq!(text(breadcrumb("/mnt/data", 40)), " / › mnt › data");
    let short = text(breadcrumb("/mnt/data/a/very/deep/folder/name", 24));
    assert!(
        short.starts_with(" … › ") && short.ends_with("name"),
        "{short}"
    );
    assert!(Span::raw(short.as_str()).width() <= 24, "{short}");
    let tiny = text(breadcrumb("/a/extremely-long-folder-name", 10));
    assert!(Span::raw(tiny.as_str()).width() <= 10, "{tiny}");
}

#[test]
fn bar_has_exact_width() {
    for pct in [0.0, 0.1, 12.5, 50.0, 99.9, 100.0] {
        let s = bar(pct, 10, Color::Cyan);
        assert_eq!(s.content.chars().count(), 10, "pct {pct}");
    }
}

#[test]
fn hints_never_overflow() {
    let keys = [("?", "help"), ("q", "quit"), ("Enter", "open")];
    for w in 0..40 {
        for keys_only in [false, true] {
            assert!(spans_width(&hints(&keys, w, keys_only)) <= w, "{w}");
        }
        // The status bar only shows whole key + label pairs.
        let pairs = hints(&keys, w, false);
        assert!(pairs.len().is_multiple_of(2), "{w}");
        for pair in pairs.chunks(2) {
            assert!(pair[1].content.trim().len() > 1, "{w}: {pair:?}");
        }
    }
    assert!(hints(&keys, 0, true).is_empty());
}

fn sample_app() -> App {
    let mut t = Tree::new(b"/data", 0, 0);
    let mut nodes = Vec::new();
    let mut names = Vec::new();
    for i in 0..200u64 {
        nodes.push(NewNode {
            size: i * 1000,
            mtime: 0,
            kind: if i % 3 == 0 { Kind::Dir } else { Kind::File },
            flags: if i == 7 { flag::ERROR } else { 0 },
        });
        names.push(format!("entry-{i}-日本-\u{1b}x").into_bytes());
    }
    t.push_children(ROOT, &nodes, names.iter().map(Vec::as_slice));
    App::with_browser(ScanJob::finished(t), Options::default())
}

fn disk_app() -> App {
    let mut app = App::with_disks(Options::default());
    app.disks.disks = (0..3u64)
        .map(|i| Disk {
            name: format!("sda{i}"),
            mount_point: PathBuf::from(format!("/mnt/disk{i}")),
            fstype: "btrfs".to_owned(),
            total: 1000 << 30,
            used: (300 + 300 * i) << 30,
            free: (700 - 300 * i) << 30,
        })
        .collect();
    app.disks.message = None;
    app
}

fn render(app: &mut App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| draw(f, app)).unwrap();
    let buf = term.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn the_bottom_bar_hints_are_recorded_where_they_are_drawn() {
    let t = crate::testdir::TestDir::new();
    t.write("dir/a.txt", b"x");
    let mut app = sample_app();
    app.files = Some(crate::files::Files::new(
        &t.path("dir"),
        crate::files::tree::Sorting::default(),
        false,
    ));
    app.screen = crate::app::Screen::Files;
    for w in [80u16, 110, 200] {
        let screen = render(&mut app, w, 24);
        let last: Vec<char> = screen.lines().nth(23).unwrap().chars().collect();
        let bar = &app.files.as_ref().unwrap().hits.bar;
        assert!(
            bar.iter().any(|b| b.key == ","),
            "{w}: settings hint: {bar:?}"
        );
        for b in bar {
            assert_eq!(b.y, 23);
            let text: String = last[b.x.start as usize..b.x.end as usize].iter().collect();
            assert!(
                text.trim_start().starts_with(&b.key),
                "{w}: {text:?} for {}",
                b.key
            );
        }
    }
    // In the filter prompt: nothing to click.
    let f = app.files.as_mut().unwrap();
    f.searching = true;
    render(&mut app, 110, 24);
    assert!(app.files.as_ref().unwrap().hits.bar.is_empty());
}

#[test]
fn renders_at_any_size_without_panic() {
    let mut app = sample_app();
    for (w, h) in [
        (0, 0),
        (1, 1),
        (20, 6),
        (35, 10),
        (45, 3),
        (80, 24),
        (130, 40),
        (200, 60),
    ] {
        render(&mut app, w, h);
        app.help = true;
        render(&mut app, w, h);
        app.help = false;
    }
    let mut disks = disk_app();
    disks.dry_run = true;
    for (w, h) in [(0, 0), (20, 6), (40, 8), (80, 24), (120, 40), (200, 60)] {
        render(&mut disks, w, h);
    }
}

#[test]
fn rows_fill_the_width_and_never_spill() {
    let mut app = sample_app();
    for w in [20u16, 44, 58, 70, 80, 110, 200] {
        let screen = render(&mut app, w, 12);
        for line in screen.lines() {
            // One symbol per cell (a wide character's second cell is a
            // separate entry in the dump).
            assert_eq!(line.chars().count(), usize::from(w), "{line:?}");
        }
        let name = if w >= 44 {
            "entry-1"
        } else {
            "Terminal too small"
        };
        assert!(screen.contains(name), "w={w}\n{screen}");
    }
}

#[test]
fn disk_cards_show_usage() {
    let mut app = disk_app();
    let screen = render(&mut app, 100, 20);
    assert!(
        screen.contains("/mnt/disk2") && screen.contains("90%"),
        "{screen}"
    );
    assert!(
        screen.contains("used") && screen.contains("free"),
        "{screen}"
    );
    // Little room: one line per disk, all still listed.
    let small = render(&mut app, 60, 10);
    assert!(small.contains("sda0") && small.contains("sda2"), "{small}");
}

#[test]
fn marked_entries_render_without_deadlock() {
    let mut app = sample_app();
    let b = app.browser.as_mut().unwrap();
    b.toggle_mark();
    b.toggle_mark();
    let screen = render(&mut app, 100, 10);
    assert!(screen.contains("2 marked"), "{screen}");
    assert!(screen.contains('●'));
}

#[test]
fn help_is_a_full_screen_and_dialogs_dim_the_rest() {
    let mut app = sample_app();
    app.help = true;
    let screen = render(&mut app, 100, 30);
    assert!(!screen.contains("entry-"), "{screen}");
    assert!(
        screen.contains("Navigate") && screen.contains("Actions"),
        "{screen}"
    );
    app.help = false;
    app.dialog = Some(Dialog::Notice {
        title: "Note".to_owned(),
        lines: vec!["hello".to_owned()],
    });
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    assert!(
        buf[(0, 0)].modifier.contains(Modifier::DIM),
        "background dimmed"
    );
    let (x, y) = (0..30)
        .flat_map(|y| (0..100).map(move |x| (x, y)))
        .find(|&(x, y)| buf[(x, y)].symbol() == "h" && buf[(x + 1, y)].symbol() == "e")
        .expect("dialog text");
    assert!(
        !buf[(x, y)].modifier.contains(Modifier::DIM),
        "dialog itself not dimmed"
    );
}

/// Files in `dir` with `n` files of 5 bytes, written just now.
fn files_app(t: &crate::testdir::TestDir, n: usize) -> App {
    for i in 0..n {
        t.write(&format!("dir/file-{i:02}.txt"), b"hello");
    }
    let mut app = sample_app();
    app.files = Some(crate::files::Files::new(
        &t.path("dir"),
        crate::files::tree::Sorting::default(),
        false,
    ));
    app.screen = crate::app::Screen::Files;
    app
}

fn press(app: &mut App, code: crossterm::event::KeyCode) -> crate::app::Flow {
    use crossterm::event::{KeyEvent, KeyModifiers};
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE))
}

#[test]
fn the_screen_follows_the_terminal_size() {
    let t = crate::testdir::TestDir::new();
    let mut app = files_app(&t, 30);
    // (columns, rows, sidebar, size column, date column)
    for (w, h, side, size, date) in [
        (40, 10, false, false, false),
        (60, 20, false, true, false),
        (79, 30, false, true, false),
        // The sidebar leaves the list 57 cells: no room for the date.
        (80, 24, true, true, false),
        (110, 30, true, true, true),
        (200, 50, true, true, true),
        (110, 15, false, true, true),
    ] {
        app.resized(w, h);
        let screen = render(&mut app, w, h);
        assert!(screen.contains("file-00"), "{w}x{h}\n{screen}");
        assert_eq!(
            screen.contains("Recents"),
            side,
            "{w}x{h} sidebar\n{screen}"
        );
        assert_eq!(screen.contains("5 B"), size, "{w}x{h} size\n{screen}");
        assert_eq!(screen.contains("just now"), date, "{w}x{h} date\n{screen}");
        // The bottom bar keeps help and settings; quit goes first.
        let bar = screen.lines().last().unwrap();
        assert!(
            bar.contains("help") && bar.contains("settings"),
            "{w}x{h}: {bar}"
        );
        assert_eq!(bar.contains("quit"), w >= 110, "{w}x{h}: {bar}");
        let keys: Vec<&str> = app
            .files
            .as_ref()
            .unwrap()
            .hits
            .bar
            .iter()
            .map(|b| b.key.as_str())
            .collect();
        assert!(
            keys.contains(&"?") && keys.contains(&","),
            "{w}x{h}: {keys:?}"
        );
    }
}

#[test]
fn a_too_small_terminal_says_so_and_keys_wait_for_a_bigger_one() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = sample_app();
    app.dialog = Some(Dialog::Notice {
        title: "Note".to_owned(),
        lines: vec!["hello".to_owned()],
    });
    for (w, h) in [(39, 24), (80, 9), (20, 6), (1, 1)] {
        app.resized(w, h);
        let screen = render(&mut app, w, h);
        assert!(!screen.contains("hello"), "{w}x{h}\n{screen}");
        assert_eq!(
            screen.contains("Terminal too small"),
            w >= 18,
            "{w}x{h}\n{screen}"
        );
        // A question that cannot be seen takes no key.
        assert_eq!(press(&mut app, KeyCode::Char('y')), crate::app::Flow::Idle);
        assert!(app.dialog.is_some(), "{w}x{h}");
    }
    app.resized(40, 10);
    assert!(render(&mut app, 40, 10).contains("hello"));
    press(&mut app, KeyCode::Char('y'));
    assert!(app.dialog.is_none(), "any key closes a notice");
    // Ctrl+C still quits.
    app.resized(30, 8);
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.on_key(ctrl_c), crate::app::Flow::Quit);
}

#[test]
fn a_resize_during_a_scan_a_dialog_or_the_menu_keeps_the_screen_whole() {
    use crossterm::event::KeyCode;
    let t = crate::testdir::TestDir::new();
    for i in 0..2000 {
        t.write(&format!("scan/d{}/f{i}", i % 40), b"x");
    }
    let opts = Options::default();
    let root = crate::storage::scan::open_root(&t.path("scan"), &opts).unwrap();
    let mut app = App::with_browser(ScanJob::start(root, opts), opts);
    let sizes = [
        (110, 30),
        (60, 20),
        (40, 10),
        (30, 8),
        (200, 50),
        (80, 24),
        (1, 1),
        (110, 30),
    ];
    for (w, h) in sizes {
        app.resized(w, h);
        let screen = render(&mut app, w, h);
        assert_eq!(screen.lines().count(), usize::from(h));
        app.tick();
    }
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while app.browser.as_ref().is_some_and(|b| b.job.running()) && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Files: the menu closes on a resize (it belongs to the old screen).
    let mut app = files_app(&t, 30);
    render(&mut app, 110, 30);
    let f = app.files.as_mut().unwrap();
    let list = f.hits.list.unwrap().area;
    f.right_click(list.x + 2, list.y);
    assert!(f.menu.is_some());
    app.resized(80, 24);
    assert!(app.files.as_ref().unwrap().menu.is_none());
    // A dialog stays and fits every size.
    app.dialog = Some(Dialog::Notice {
        title: "Note".to_owned(),
        lines: vec!["hello".to_owned()],
    });
    for (w, h) in [(60, 20), (40, 10), (200, 50), (80, 24)] {
        app.resized(w, h);
        assert!(render(&mut app, w, h).contains("hello"), "{w}x{h}");
    }
    app.dialog = None;
    // The selected row stays in view on a smaller screen; a taller one
    // shows the rows above it, never empty rows below.
    press(&mut app, KeyCode::Char('G'));
    app.resized(110, 12);
    let low = render(&mut app, 110, 12);
    assert!(low.contains("file-29") && !low.contains("file-00"), "{low}");
    app.resized(110, 40);
    let tall = render(&mut app, 110, 40);
    assert!(
        tall.contains("file-29") && tall.contains("file-00"),
        "{tall}"
    );
    assert_eq!(app.files.as_ref().unwrap().offset, 0);
}

#[test]
fn dry_run_is_shown() {
    let mut app = sample_app();
    assert!(!render(&mut app, 100, 10).contains("DRY-RUN"));
    app.dry_run = true;
    assert!(render(&mut app, 100, 10).contains("DRY-RUN"));
    assert!(render(&mut app, 40, 10).contains("DRY-RUN"));
}

#[test]
fn shows_largest_first_and_follows_cursor() {
    let mut app = sample_app();
    let screen = render(&mut app, 100, 10);
    assert!(screen.contains("entry-199-"), "{screen}");
    assert!(screen.contains("data"));
    assert!(screen.contains(" ? "), "help key cap\n{screen}");
    assert!(!screen.contains('\u{1b}'));
    app.browser.as_mut().unwrap().bottom();
    let screen = render(&mut app, 100, 10);
    assert!(screen.contains("entry-0-"), "{screen}");
    assert!(!screen.contains("entry-199-"));
    assert!(screen.contains("200/200"), "{screen}");
}

#[test]
fn ascii_mode_draws_only_ascii() {
    let mut app = sample_app();
    app.browser.as_mut().unwrap().toggle_mark();
    app.help = true;
    theme::set_ascii(true);
    let screen = render(&mut app, 100, 30);
    theme::set_ascii(false);
    assert!(screen.is_ascii(), "{screen}");
}

#[test]
fn files_view_renders_at_any_size() {
    let t = crate::testdir::TestDir::new();
    t.write("dir/sub/inner.txt", b"x");
    t.write("dir/notes.txt", b"hello");
    let mut app = sample_app();
    app.files = Some(crate::files::Files::new(
        &t.path("dir"),
        crate::files::tree::Sorting::default(),
        true,
    ));
    app.screen = crate::app::Screen::Files;
    for (w, h) in [(1, 1), (20, 6), (60, 10), (100, 24), (200, 60)] {
        let screen = render(&mut app, w, h);
        if w >= 60 {
            assert!(
                screen.contains("› ■ sub ") && screen.contains("notes.txt"),
                "flat: no `/` after a folder: {screen}"
            );
            if w >= 100 {
                assert!(
                    screen.contains("1 item") && screen.contains("5 B"),
                    "{screen}"
                );
            }
            assert!(!screen.contains("entry-"), "no Storage list: {screen}");
        }
        if h >= 10 {
            // Flat (the default): no frame around the selected row, a line
            // beside the sidebar.
            assert!(!screen.contains('╭'), "flat row: {screen}");
            if w >= 80 {
                assert!(screen.contains('│'), "{screen}");
            }
            if w >= 80 && h >= 16 {
                assert!(screen.contains("─┬─"), "{screen}");
            }
            if (w, h) == (100, 24) {
                app.help = true;
                let help = render(&mut app, w, h);
                app.help = false;
                assert!(help.contains("Press any key to close."), "{help}");
            }
            crate::core::theme::Look::Boxed.set_current();
            let boxed = render(&mut app, w, h);
            crate::core::theme::Look::Flat.set_current();
            assert!(
                boxed.contains('╭') && boxed.contains('╰') && boxed.contains("sub/"),
                "boxed row: {boxed}"
            );
        }
    }
}

fn mouse(kind: crossterm::event::MouseEventKind, x: u16, y: u16) -> crossterm::event::MouseEvent {
    crossterm::event::MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: crossterm::event::KeyModifiers::NONE,
    }
}

fn left_click() -> crossterm::event::MouseEventKind {
    crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left)
}

/// The spot of the hint for `key` in what was last drawn.
fn hint(app: &App, key: &str) -> (u16, u16) {
    let b = app.clicks.keys.iter().find(|b| b.key == key);
    let b = b.unwrap_or_else(|| panic!("no {key} hint in {:?}", app.clicks.keys));
    (b.x.start + 1, b.y)
}

#[test]
fn storage_rows_and_bottom_bar_hints_take_clicks() {
    use crate::app::Flow;
    use crossterm::event::MouseEventKind;
    let now = std::time::Instant::now();
    let mut app = sample_app();
    let sel = |a: &App| a.browser.as_ref().unwrap().selected;
    // Not drawn yet: nothing.
    assert_eq!(app.on_mouse(mouse(left_click(), 5, 5), now), Flow::Idle);
    for (w, h) in [(110u16, 30u16), (80, 24)] {
        let screen = render(&mut app, w, h);
        let rows = app.clicks.list.rows.clone();
        assert_eq!(rows.len(), usize::from(h) - 3, "{w}x{h}: one per list line");
        assert_eq!(rows[0], (2, 0));
        // The bar hints are where they are drawn.
        let last: Vec<char> = screen
            .lines()
            .nth(usize::from(h) - 1)
            .unwrap()
            .chars()
            .collect();
        for b in &app.clicks.keys {
            assert_eq!(b.y, h - 1);
            let text: String = last[b.x.start as usize..b.x.end as usize].iter().collect();
            assert!(
                text.trim_start().starts_with(&b.key),
                "{w}: {text:?} for {}",
                b.key
            );
        }
    }
    let rows = app.clicks.list.rows.clone();
    // A click selects; the next one waits for a new frame.
    assert_eq!(
        app.on_mouse(mouse(left_click(), 5, rows[2].0), now),
        Flow::Redraw
    );
    assert_eq!(sel(&app), 2);
    assert_eq!(
        app.on_mouse(mouse(left_click(), 5, rows[3].0), now),
        Flow::Idle
    );
    render(&mut app, 80, 24);
    // Beside the list (the header): nothing.
    assert_eq!(app.on_mouse(mouse(left_click(), 5, 0), now), Flow::Idle);
    // The wheel: three rows.
    let down = mouse(MouseEventKind::ScrollDown, 5, 5);
    assert_eq!(app.on_mouse(down, now), Flow::Redraw);
    assert_eq!(sel(&app), 5);
    render(&mut app, 80, 24);
    // A double click on a folder row opens it.
    let folder = {
        let b = app.browser.as_ref().unwrap();
        let t = b.job.lock();
        (0..b.view.len().min(rows.len()))
            .find(|&i| t.node(b.view[i]).kind == Kind::Dir)
            .unwrap()
    };
    let y = app
        .clicks
        .list
        .rows
        .iter()
        .find(|r| r.1 == folder)
        .unwrap()
        .0;
    app.on_mouse(mouse(left_click(), 5, y), now);
    render(&mut app, 80, 24);
    assert_eq!(app.on_mouse(mouse(left_click(), 5, y), now), Flow::Redraw);
    assert_ne!(app.browser.as_ref().unwrap().dir, ROOT, "opened");
    // A bar hint does what its key does: ? opens the help, a click closes it.
    render(&mut app, 80, 24);
    let (x, y) = hint(&app, "?");
    assert_eq!(app.on_mouse(mouse(left_click(), x, y), now), Flow::Redraw);
    assert!(app.help);
    render(&mut app, 80, 24);
    assert_eq!(app.on_mouse(mouse(left_click(), 40, 10), now), Flow::Redraw);
    assert!(!app.help);
    // While searching (a text field): nothing.
    render(&mut app, 80, 24);
    app.browser.as_mut().unwrap().searching = true;
    render(&mut app, 80, 24);
    assert_eq!(app.on_mouse(down, now), Flow::Idle);
}

#[test]
fn both_storage_bars_show_tab_to_files_and_a_click_on_it_goes_there() {
    use crate::app::{Flow, Screen};
    let t = crate::testdir::TestDir::new();
    t.write("dir/a.txt", b"x");
    let now = std::time::Instant::now();
    for disks in [true, false] {
        for (w, h) in [(60u16, 24u16), (80, 24), (110, 30), (200, 40)] {
            let mut app = if disks { disk_app() } else { sample_app() };
            app.files = Some(crate::files::Files::new(
                &t.path("dir"),
                crate::files::tree::Sorting::default(),
                false,
            ));
            let screen = render(&mut app, w, h);
            let last = screen.lines().nth(usize::from(h) - 1).unwrap();
            assert!(last.contains(" Tab  files"), "{disks} {w}x{h}: {last:?}");
            // `?`, `Tab` and `q` are the first hints: the last to go.
            let keys: Vec<&str> = app.clicks.keys.iter().map(|b| b.key.as_str()).collect();
            assert_eq!(keys[..3], ["?", "Tab", "q"], "{disks} {w}x{h}");
            let (x, y) = hint(&app, "Tab");
            assert_eq!(app.on_mouse(mouse(left_click(), x, y), now), Flow::Redraw);
            assert_eq!(app.screen, Screen::Files, "{disks} {w}x{h}");
        }
    }
}

#[test]
fn a_dialog_closes_on_its_esc_hint_but_never_takes_an_answer() {
    use crate::app::Flow;
    let now = std::time::Instant::now();
    let t = crate::testdir::TestDir::new();
    t.write("data/a.txt", &[1; 5000]);
    let opts = Options::default();
    let root = crate::storage::scan::open_root(&t.path("data"), &opts).unwrap();
    let tree = crate::storage::scan::scan(root, &opts, &crate::storage::scan::Progress::default());
    let mut app = App::with_browser(ScanJob::finished(tree), opts);
    render(&mut app, 100, 30);
    // d from the bar: the same question as the key.
    let (x, y) = hint(&app, "d");
    assert_eq!(app.on_mouse(mouse(left_click(), x, y), now), Flow::Redraw);
    assert!(
        matches!(app.dialog, Some(Dialog::Confirm(_))),
        "the trash question"
    );
    render(&mut app, 100, 30);
    // y (the answer), the wheel, a click elsewhere: nothing.
    let (x, y) = hint(&app, "y");
    assert_eq!(app.on_mouse(mouse(left_click(), x, y), now), Flow::Idle);
    let wheel = mouse(crossterm::event::MouseEventKind::ScrollDown, 50, 15);
    assert_eq!(app.on_mouse(wheel, now), Flow::Idle);
    assert_eq!(app.on_mouse(mouse(left_click(), 1, 1), now), Flow::Idle);
    assert!(app.dialog.is_some() && t.path("data/a.txt").exists());
    // Esc: closed, nothing done.
    let (x, y) = hint(&app, "Esc");
    assert_eq!(app.on_mouse(mouse(left_click(), x, y), now), Flow::Redraw);
    assert!(app.dialog.is_none() && app.running.is_none());
    assert!(t.path("data/a.txt").exists());
    // A list dialog (L): the wheel moves in it.
    render(&mut app, 100, 30);
    app.on_key(crossterm::event::KeyEvent::from(
        crossterm::event::KeyCode::Char('L'),
    ));
    assert!(matches!(app.dialog, Some(Dialog::Largest(_))));
    render(&mut app, 100, 30);
    let (x, y) = hint(&app, "Esc");
    assert_eq!(app.on_mouse(mouse(left_click(), x, y), now), Flow::Redraw);
    assert!(app.dialog.is_none());
}

#[test]
fn disks_and_the_files_sidebar_hints_take_clicks() {
    use crate::app::Flow;
    let now = std::time::Instant::now();
    let mut app = disk_app();
    render(&mut app, 110, 30);
    let rows = app.clicks.list.rows.clone();
    let y = rows.iter().find(|r| r.1 == 2).unwrap().0;
    assert_eq!(app.on_mouse(mouse(left_click(), 5, y), now), Flow::Redraw);
    assert_eq!(app.disks.selected, 2);
    // Every line of a disk card belongs to that disk.
    assert!(rows.iter().filter(|r| r.1 == 1).count() >= 2, "{rows:?}");
    // The Files sidebar: `?` and `b` under it are clickable.
    let t = crate::testdir::TestDir::new();
    t.write("dir/a.txt", b"x");
    let mut app = sample_app();
    app.files = Some(crate::files::Files::new(
        &t.path("dir"),
        crate::files::tree::Sorting::default(),
        false,
    ));
    app.screen = crate::app::Screen::Files;
    let screen = render(&mut app, 110, 30);
    let side = app.files.as_ref().unwrap().hits.side.clone().unwrap();
    let b = side.keys.iter().find(|b| b.key == "b").unwrap();
    let line: Vec<char> = screen
        .lines()
        .nth(usize::from(b.y))
        .unwrap()
        .chars()
        .collect();
    let text: String = line[b.x.start as usize..b.x.end as usize].iter().collect();
    assert!(
        text.trim_start().starts_with('b') && text.contains("hide"),
        "{text:?}"
    );
    let q = side.keys.iter().find(|b| b.key == "?").unwrap();
    assert_eq!(
        app.on_mouse(mouse(left_click(), q.x.start, q.y), now),
        Flow::Redraw
    );
    assert!(app.help, "the help");
    render(&mut app, 110, 30);
    app.on_mouse(mouse(left_click(), 50, 10), now);
    assert!(!app.help);
    render(&mut app, 110, 30);
    assert_eq!(
        app.on_mouse(mouse(left_click(), b.x.start, b.y), now),
        Flow::Redraw
    );
    let screen = render(&mut app, 110, 30);
    assert!(!screen.contains(" hide "), "sidebar hidden");
}
