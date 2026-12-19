//! CakeFS: fast terminal file manager and disk usage viewer for Arch Linux.

mod app;
mod cli;
mod core;
mod files;
mod storage;
#[cfg(test)]
mod testdir;
mod tui;
mod ui;
mod update;

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event};

use crate::app::{App, Flow};
use crate::core::{config, signals, theme};
use crate::storage::browser::ScanJob;
use crate::storage::scan::{self, Options, Progress, Root};
use crate::storage::tree::ROOT;
use crate::ui::format_size;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Set this environment variable to make the app panic right after the first
/// frame. Used to verify that the panic hook restores the terminal.
const DEBUG_PANIC_ENV: &str = "CAKEFS_DEBUG_PANIC";

/// Longest time between two screen updates while a scan or an action runs.
/// Idle = no wakeups at all.
pub const SCAN_REFRESH: Duration = Duration::from_millis(100);

/// Wake-up interval while a scan runs: the end of a scan (and its first
/// rows) show up this soon; the list is still re-sorted at most every
/// [`SCAN_REFRESH`].
pub const SCAN_POLL: Duration = Duration::from_millis(5);

/// Exit after `--check-update` / `--update`.
fn done(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cakefs: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let mut args = match cli::parse(std::env::args_os().skip(1)) {
        Ok(cli::Command::Run(args)) => args,
        Ok(cli::Command::Help) => {
            print!("{}", cli::HELP);
            return ExitCode::SUCCESS;
        }
        Ok(cli::Command::Version) => {
            println!("cakefs {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Ok(cli::Command::CheckUpdate) => {
            let r = update::Setup::from_system().and_then(|s| update::check(&s, &mut io::stdout()));
            return done(r);
        }
        Ok(cli::Command::Update) => {
            let log = core::log::Log::open_default(false);
            let r = update::Setup::from_system()
                .and_then(|s| update::update(&s, log, &mut io::stdin().lock(), &mut io::stdout()));
            return done(r);
        }
        Err(msg) => {
            eprintln!("cakefs: {msg}\nUse --help for help.");
            return ExitCode::from(2);
        }
    };
    if let Some(msg) = cli::root_refusal(args.summary, rustix::process::geteuid().is_root()) {
        eprintln!("cakefs: {msg}");
        return ExitCode::FAILURE;
    }
    // The config file is for the interactive screen; `-s` (scripts) stays
    // like `du`. Command line options win: they can only switch things on.
    let (config, mut config_message) = if args.summary {
        (config::Config::default(), None)
    } else {
        config::load()
    };
    args.opts.one_file_system |= config.one_file_system;
    args.opts.apparent_size |= config.apparent_size;
    theme::Depth::detect(
        std::env::var_os("COLORTERM").as_deref(),
        std::env::var_os("TERM").as_deref(),
    )
    .set_current();
    let mut follow = None;
    if let Some(note) = core::system_theme::use_theme(config.theme, &mut follow) {
        config_message = Some(match config_message {
            Some(m) => format!("{m} · {note}"),
            None => note,
        });
    }
    let utf8 = theme::locale_is_utf8(|k| std::env::var_os(k));
    theme::set_ascii(!utf8);
    config.icons.effective(utf8).set_current();
    config.look.set_current();
    // Without a MAP the start screen is the disk list (`-s` scans ".").
    let path = match (&args.path, args.summary) {
        (Some(p), _) => Some(p.as_path()),
        (None, true) => Some(Path::new(".")),
        (None, false) => None,
    };
    let root = match path.map(|p| (p, scan::open_root(p, &args.opts))) {
        None => None,
        Some((_, Ok(root))) => Some(root),
        Some((p, Err(e))) => {
            eprintln!("cakefs: {}: {e}", p.display());
            return ExitCode::FAILURE;
        }
    };
    let with_flags = |mut app: App| {
        app.dry_run = args.dry_run;
        app.follow = follow;
        app.configure(&config, config_message.clone());
        app
    };
    let result = match root {
        Some(root) if args.summary => summary(root, &args.opts, args.json),
        Some(root) => interactive(with_flags(App::with_browser(
            ScanJob::start(root, args.opts),
            args.opts,
        ))),
        // Without a FOLDER the app starts in the Files view (home folder).
        None => {
            let mut app = with_flags(App::with_disks(args.opts));
            // `start-view = storage`: the disk list (its message is set).
            if config.start_view == core::prefs::StartView::Files {
                app.show_files(None);
                if let Some(m) = config_message {
                    app.add_files_message(&m);
                }
            }
            interactive(app)
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cakefs: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `--summary`: print `<bytes>\t<path>` like `du -s -B1` (or `du -sb` with
/// `--apparent-size`), or with `json` the report of
/// [`storage::report`], and statistics on stderr.
fn summary(root: Root, opts: &Options, json: bool) -> io::Result<()> {
    let start = Instant::now();
    let path = root.path().to_owned();
    let progress = Progress::default();
    let tree = scan::scan(root, opts, &progress);
    let elapsed = start.elapsed();
    let node = *tree.node(ROOT);
    if json {
        let errors = progress.errors.load(Relaxed);
        let report = storage::report::json(&tree, opts, errors, elapsed.as_secs_f64());
        io::stdout().write_all(report.as_bytes())?;
    } else {
        writeln!(io::stdout(), "{}\t{}", { node.size }, path.display())?;
    }
    eprintln!(
        "{}, {}, {:.3} s, tree {}",
        plain_count({ node.items }.into(), "item", "items"),
        plain_count(progress.errors.load(Relaxed), "error", "errors"),
        elapsed.as_secs_f64(),
        format_size(tree.heap_bytes() as u64),
    );
    Ok(())
}

/// `1 item`, `2 items`: without thousands separators, for scripts.
fn plain_count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn interactive(mut app: App) -> io::Result<()> {
    signals::install(|| {
        let _ = tui::restore();
    });
    let mut terminal = tui::init()?;
    if let Ok(size) = terminal.size() {
        app.resized(size.width, size.height);
    }
    let result = run(&mut terminal, &mut app);
    // Also when the terminal went away (read error): stop a running job
    // the safe way and wait for it before the process ends.
    app.stop_job();
    tui::restore()?;
    result
}

/// Event-driven main loop: blocks on input when idle; while a scan or an
/// action runs it also wakes up periodically (see [`App::wakeup`]). Queued
/// keys are handled together and followed by one redraw, so key repeat
/// never lags behind.
fn run(terminal: &mut tui::Tui, app: &mut App) -> io::Result<()> {
    if let Some(on) = app.take_mouse_change() {
        tui::set_mouse(on)?;
    }
    terminal.draw(|f| ui::draw(f, app))?;
    if std::env::var_os(DEBUG_PANIC_ENV).is_some() {
        panic!("{DEBUG_PANIC_ENV} is set: test panic");
    }
    loop {
        let mut ready = match app.wakeup() {
            Some(timeout) => event::poll(timeout)?,
            None => true, // event::read below blocks
        };
        let mut redraw = false;
        while ready {
            match event::read()? {
                Event::Key(key) => match app.on_key(key) {
                    Flow::Quit => return Ok(()),
                    Flow::Redraw => redraw = true,
                    Flow::Idle => {}
                },
                Event::Mouse(m) => match app.on_mouse(m, Instant::now()) {
                    Flow::Quit => return Ok(()),
                    Flow::Redraw => redraw = true,
                    Flow::Idle => {}
                },
                Event::Resize(w, h) => {
                    app.resized(w, h);
                    redraw = true;
                }
                _ => {}
            }
            ready = event::poll(Duration::ZERO)?;
        }
        if let Some(on) = app.take_mouse_change() {
            tui::set_mouse(on)?;
        }
        redraw |= app.tick();
        if redraw {
            terminal.draw(|f| ui::draw(f, app))?;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn summary_counts_use_the_singular_for_one() {
        use super::plain_count;
        assert_eq!(plain_count(1, "item", "items"), "1 item");
        assert_eq!(plain_count(0, "error", "errors"), "0 errors");
        assert_eq!(plain_count(12345, "item", "items"), "12345 items");
    }
}
