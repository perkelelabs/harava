//! Graceful stop flag for `SIGTERM` and `SIGINT`.
//!
//! Installing the signal handlers connects `SIGTERM` and `SIGINT` to one
//! process-global atomic integer. The handler writes only that integer and
//! does nothing else (no allocation, no I/O, no exit). A second signal leaves
//! the first signal number in place so that saving state files and stopping a
//! child process group run to completion.

use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicI32, Ordering};

/// `0` when no signal arrived, else the signal number (`SIGINT` or `SIGTERM`).
static GLOBAL_SIGNAL: AtomicI32 = AtomicI32::new(0);

/// Sentinel stored in a local flag when stopped programmatically without a
/// POSIX signal.
const PROGRAMMATIC_STOP: i32 = -1;

/// Cooperative stop signal checked between items, between file removals, and
/// while waiting for an external command.
#[derive(Debug, Clone, Default)]
pub struct StopFlag {
    inner: Inner,
}

#[derive(Debug, Clone, Default)]
enum Inner {
    #[default]
    Never,
    Global,
    Local(Arc<AtomicI32>),
    #[cfg(test)]
    After(Arc<AtomicUsize>),
}

impl StopFlag {
    /// A flag that is never set.
    pub fn never() -> Self {
        Self {
            inner: Inner::Never,
        }
    }

    /// An independent flag for tests.
    pub fn new() -> Self {
        Self {
            inner: Inner::Local(Arc::new(AtomicI32::new(0))),
        }
    }

    /// A test flag that becomes set after `checks` calls to
    /// [`StopFlag::is_requested`].
    #[cfg(test)]
    pub fn after_checks(checks: usize) -> Self {
        Self {
            inner: Inner::After(Arc::new(AtomicUsize::new(checks))),
        }
    }

    /// Installs POSIX `SIGTERM` and `SIGINT` handlers and returns a flag backed
    /// by them.
    pub fn install_signals() -> Self {
        install_handler(libc::SIGTERM);
        install_handler(libc::SIGINT);
        Self {
            inner: Inner::Global,
        }
    }

    /// Requests a stop on a local flag. No-op on [`StopFlag::never`].
    pub fn request(&self) {
        self.record(PROGRAMMATIC_STOP);
    }

    /// Requests a stop with a specific POSIX signal number (for example
    /// `libc::SIGTERM` or `libc::SIGINT`).
    pub fn request_signal(&self, signal: i32) {
        self.record(signal);
    }

    fn record(&self, value: i32) {
        match &self.inner {
            Inner::Never => {}
            Inner::Global => {
                let _ =
                    GLOBAL_SIGNAL.compare_exchange(0, value, Ordering::Relaxed, Ordering::Relaxed);
            }
            Inner::Local(flag) => {
                let _ = flag.compare_exchange(0, value, Ordering::Relaxed, Ordering::Relaxed);
            }
            #[cfg(test)]
            Inner::After(remaining) => {
                remaining.store(0, Ordering::Relaxed);
            }
        }
    }

    /// True once a stop was requested.
    pub fn is_requested(&self) -> bool {
        match &self.inner {
            Inner::Never => false,
            Inner::Global => GLOBAL_SIGNAL.load(Ordering::Relaxed) != 0,
            Inner::Local(flag) => flag.load(Ordering::Relaxed) != 0,
            #[cfg(test)]
            Inner::After(remaining) => {
                let current = remaining.load(Ordering::Relaxed);
                if current == 0 {
                    true
                } else {
                    let _ = remaining.compare_exchange(
                        current,
                        current - 1,
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    );
                    false
                }
            }
        }
    }

    /// The POSIX signal number that triggered the stop, or `None` when not
    /// stopped or stopped without a signal.
    pub fn signal(&self) -> Option<i32> {
        let value = match &self.inner {
            Inner::Never => 0,
            Inner::Global => GLOBAL_SIGNAL.load(Ordering::Relaxed),
            Inner::Local(flag) => flag.load(Ordering::Relaxed),
            #[cfg(test)]
            Inner::After(_) => 0,
        };
        (value > 0).then_some(value)
    }

    /// The conventional shell exit code for the stop signal (`130` for
    /// `SIGINT`, `143` for `SIGTERM`).
    pub fn exit_code(&self) -> u8 {
        match self.signal() {
            Some(sig) if (1..128).contains(&sig) => 128 + sig as u8,
            _ => 128 + libc::SIGTERM as u8,
        }
    }
}

extern "C" fn handle_signal(sig: libc::c_int) {
    let _ = GLOBAL_SIGNAL.compare_exchange(0, sig, Ordering::Relaxed, Ordering::Relaxed);
}

fn install_handler(sig: libc::c_int) {
    // SAFETY: `handle_signal` performs only one relaxed atomic compare-exchange
    // on a static `AtomicI32`, which is async-signal-safe. `sa_mask` is zeroed
    // with `sigemptyset`. `SA_RESTART` keeps syscalls in `fsops` and `state`
    // from failing with `EINTR` while our loops poll the flag explicitly.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handle_signal as *const () as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(sig, &action, std::ptr::null_mut());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_flag_stays_false() {
        let flag = StopFlag::never();
        assert!(!flag.is_requested());
        flag.request();
        assert!(!flag.is_requested());
        assert_eq!(flag.signal(), None);
    }

    #[test]
    fn local_flag_keeps_first_signal_and_maps_exit_code() {
        let flag = StopFlag::new();
        assert!(!flag.is_requested());
        flag.request_signal(libc::SIGINT);
        assert!(flag.is_requested());
        assert_eq!(flag.signal(), Some(libc::SIGINT));
        assert_eq!(flag.exit_code(), 130);

        // A second signal is idempotent and preserves the first.
        flag.request_signal(libc::SIGTERM);
        assert_eq!(flag.signal(), Some(libc::SIGINT));
        assert_eq!(flag.exit_code(), 130);

        let term = StopFlag::new();
        term.request_signal(libc::SIGTERM);
        assert_eq!(term.exit_code(), 143);
    }

    #[test]
    fn after_checks_triggers_after_n_calls() {
        let flag = StopFlag::after_checks(2);
        assert!(!flag.is_requested());
        assert!(!flag.is_requested());
        assert!(flag.is_requested());
        assert!(flag.is_requested());
    }
}
