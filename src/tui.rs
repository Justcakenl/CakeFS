//! Terminal setup and restore.
//!
//! The release profile uses `panic = "abort"`, so no destructors run on a
//! panic. The panic hook is the only place that can restore the terminal; it
//! runs before the abort.

use std::io::{self, Stdout, Write, stdout};
use std::panic;

use crossterm::{
    cursor::Show,
    event::DisableMouseCapture,
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, backend::CrosstermBackend};

pub type Tui = Terminal<CrosstermBackend<Stdout>>;

/// Install the panic hook, then enter raw mode and the alternate screen.
pub fn init() -> io::Result<Tui> {
    install_panic_hook();
    enable_raw_mode()?;
    if let Err(e) = execute!(stdout(), EnterAlternateScreen) {
        let _ = restore();
        return Err(e);
    }
    Terminal::new(CrosstermBackend::new(stdout())).inspect_err(|_| {
        let _ = restore();
    })
}

/// Turn the terminal's mouse reports on (clicks and the wheel only: modes
/// 1000 and 1006, never the move reports of 1002/1003) or off (every mouse
/// mode).
pub fn set_mouse(on: bool) -> io::Result<()> {
    let mut out = stdout();
    if on {
        out.write_all(b"\x1b[?1000h\x1b[?1006h")?;
    } else {
        execute!(out, DisableMouseCapture)?;
    }
    out.flush()
}

/// Mouse reports off, leave the alternate screen, show the cursor and
/// disable raw mode. Safe to call more than once and when the terminal
/// was never set up; the mouse is switched off also when it was never on
/// (this runs on exit, from the panic hook and from the signal handler).
pub fn restore() -> io::Result<()> {
    let mut out = stdout();
    let screen = execute!(out, DisableMouseCapture, LeaveAlternateScreen, Show);
    let raw = disable_raw_mode();
    let _ = out.flush();
    screen.and(raw)
}

fn install_panic_hook() {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = restore();
        previous(info);
    }));
}
