//! Clean exit on SIGTERM, SIGHUP (terminal closed), SIGINT and SIGQUIT.
//!
//! The signal handler only writes the signal number into a pipe. A small
//! thread reads it, stops a running delete/move/copy the same way as Esc
//! (the job cleans up its partial copy and logs), waits until that job has
//! finished, restores the terminal and then ends the process with the
//! signal's default action.
//!
//! A terminal that goes away is handled as SIGHUP too. Without a
//! controlling terminal the kernel sends no SIGHUP when it closes, and the
//! input reader (crossterm) then spins on end-of-file at full CPU; a second
//! small thread waits for the hangup and starts the same clean exit.

use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const SIGNALS: [libc::c_int; 4] = [libc::SIGTERM, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT];

/// Upper bound for waiting on a running job before exiting anyway.
const JOB_WAIT: Duration = Duration::from_secs(60);

static PIPE_WRITE: AtomicI32 = AtomicI32::new(-1);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static CANCELS: Mutex<Vec<Arc<AtomicBool>>> = Mutex::new(Vec::new());

extern "C" fn on_signal(sig: libc::c_int) {
    let fd = PIPE_WRITE.load(SeqCst);
    if fd >= 0 {
        let byte = sig as u8;
        // SAFETY: write(2) is async-signal-safe; the buffer is one valid byte.
        unsafe { libc::write(fd, (&raw const byte).cast(), 1) };
    }
}

/// Install the handlers. `restore` puts the terminal back.
pub fn install(restore: fn()) {
    let mut fds: [RawFd; 2] = [-1; 2];
    // SAFETY: `fds` has room for the two descriptors pipe2 writes.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return; // keep the default behavior
    }
    let [read_fd, write_fd] = fds;
    PIPE_WRITE.store(write_fd, SeqCst);
    let spawned = thread::Builder::new()
        .name("signals".to_owned())
        .spawn(move || {
            let mut byte = 0u8;
            loop {
                // SAFETY: reads one byte into a valid buffer.
                let n = unsafe { libc::read(read_fd, (&raw mut byte).cast(), 1) };
                if n == 1 {
                    shutdown(libc::c_int::from(byte), restore);
                }
                if n == 0
                    || (n < 0
                        && std::io::Error::last_os_error().kind()
                            != std::io::ErrorKind::Interrupted)
                {
                    return;
                }
            }
        });
    if spawned.is_err() {
        return;
    }
    // SAFETY: isatty only inspects the descriptor.
    let ttys: Vec<RawFd> = [0, 1]
        .into_iter()
        .filter(|&fd| unsafe { libc::isatty(fd) } == 1)
        .collect();
    if !ttys.is_empty() {
        let _ = thread::Builder::new()
            .name("hangup".to_owned())
            .spawn(move || {
                if wait_hangup(&ttys) {
                    on_signal(libc::SIGHUP);
                }
            });
    }
    for sig in SIGNALS {
        // SAFETY: a zeroed sigaction is valid; the handler is an
        // `extern "C" fn(c_int)` that only calls async-signal-safe write(2).
        // Handlers are reset to the default in child processes on exec.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_signal as *const () as libc::sighandler_t;
            sa.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&raw mut sa.sa_mask);
            libc::sigaction(sig, &raw const sa, std::ptr::null_mut());
        }
    }
}

/// Block until one of the terminal descriptors `fds` hangs up (`true`);
/// `false` when they cannot be watched (closed, poll error).
fn wait_hangup(fds: &[RawFd]) -> bool {
    let mut polls: Vec<libc::pollfd> = fds
        .iter()
        .map(|&fd| libc::pollfd {
            fd,
            events: 0, // only POLLHUP, POLLERR and POLLNVAL are reported
            revents: 0,
        })
        .collect();
    loop {
        // SAFETY: `polls` is a valid array of `polls.len()` entries.
        let n = unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as libc::nfds_t, -1) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        if polls.iter().any(|p| p.revents & libc::POLLNVAL != 0) {
            return false;
        }
        if polls
            .iter()
            .any(|p| p.revents & (libc::POLLHUP | libc::POLLERR) != 0)
        {
            return true;
        }
    }
}

fn shutdown(sig: libc::c_int, restore: fn()) {
    for c in CANCELS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
    {
        c.store(true, SeqCst);
    }
    let end = Instant::now() + JOB_WAIT;
    while ACTIVE.load(SeqCst) > 0 && Instant::now() < end {
        thread::sleep(Duration::from_millis(10));
    }
    restore();
    // SAFETY: back to the default action, then deliver the signal again so
    // the parent sees the usual "killed by signal" status.
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
    std::process::exit(128 + sig);
}

/// Registration of a running job; dropped when the job's thread is done.
pub struct JobGuard(Arc<AtomicBool>);

/// Register a job that can be stopped through `cancel`. Call before the
/// job thread starts and move the guard into it.
pub fn job(cancel: Arc<AtomicBool>) -> JobGuard {
    ACTIVE.fetch_add(1, SeqCst);
    CANCELS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Arc::clone(&cancel));
    JobGuard(cancel)
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        CANCELS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|c| !Arc::ptr_eq(c, &self.0));
        ACTIVE.fetch_sub(1, SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_register_and_unregister() {
        let base = ACTIVE.load(SeqCst);
        let flag = Arc::new(AtomicBool::new(false));
        let g = job(Arc::clone(&flag));
        assert_eq!(ACTIVE.load(SeqCst), base + 1);
        for c in CANCELS.lock().unwrap().iter() {
            if Arc::ptr_eq(c, &flag) {
                c.store(true, SeqCst);
            }
        }
        assert!(flag.load(SeqCst));
        drop(g);
        assert_eq!(ACTIVE.load(SeqCst), base);
        assert!(
            !CANCELS
                .lock()
                .unwrap()
                .iter()
                .any(|c| Arc::ptr_eq(c, &flag))
        );
    }

    #[test]
    fn a_closed_terminal_is_seen_as_a_hangup() {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: valid out pointers; no name, termios or size requested.
        let made = unsafe {
            libc::openpty(
                &raw mut master,
                &raw mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        assert_eq!(made, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || tx.send(wait_hangup(&[slave])).unwrap());
        // Still open: no hangup.
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        // SAFETY: closes the master this test opened.
        unsafe { libc::close(master) };
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true));
        // SAFETY: closes the slave this test opened.
        unsafe { libc::close(slave) };
        // A descriptor that is not open cannot be watched: give up, do not
        // spin (a high number, so no other test's file can reuse it).
        assert!(!wait_hangup(&[1_000_000]));
    }
}
