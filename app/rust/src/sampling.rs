//! The threads that sample the system, and their end with the app.
//!
//! Windows keeps the event sessions a collector listens to (network, disk
//! and frames per process) until someone stops them, also after the program
//! has ended. Dropping the collector stops them, so the runner ends the
//! sampling before the process does (`app/windows/runner/main.cpp`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long closing the app waits at most. The window is already gone then.
const PATIENCE: Duration = Duration::from_secs(5);

pub(crate) static SAMPLING: Sampling = Sampling::new();

pub(crate) struct Sampling {
    ended: AtomicBool,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Sampling {
    const fn new() -> Self {
        Self {
            ended: AtomicBool::new(false),
            threads: Mutex::new(Vec::new()),
        }
    }

    fn threads(&self) -> MutexGuard<'_, Vec<JoinHandle<()>>> {
        self.threads.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lets [`Sampling::end`] wait for `thread`.
    pub(crate) fn add(&self, thread: JoinHandle<()>) {
        let mut threads = self.threads();
        threads.retain(|t| !t.is_finished());
        threads.push(thread);
    }

    /// Sleeps until `at`. Returns `false`, at once, when sampling ends.
    pub(crate) fn sleep_until(&self, at: Instant) -> bool {
        while !self.ended.load(Ordering::Acquire) {
            let left = at.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::park_timeout(left);
        }
        false
    }

    /// Ends the threads and waits for them, at most `patience`. Returns
    /// whether all of them have ended.
    fn end(&self, patience: Duration) -> bool {
        self.ended.store(true, Ordering::Release);
        let threads = std::mem::take(&mut *self.threads());
        for t in &threads {
            t.thread().unpark();
        }
        let until = Instant::now() + patience;
        while threads.iter().any(|t| !t.is_finished()) {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }
}

/// Ends all sampling. Called by the Windows runner after its window closed,
/// not by Dart, which has ended by then.
#[no_mangle]
pub extern "C" fn glasstask_end_sampling() {
    SAMPLING.end(PATIENCE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn ending_wakes_a_sleeping_thread_and_waits_until_it_cleaned_up() {
        static S: Sampling = Sampling::new();
        struct Cleanup(Arc<AtomicBool>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                std::thread::sleep(Duration::from_millis(50));
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let cleaned = Arc::new(AtomicBool::new(false));
        let cleanup = Cleanup(cleaned.clone());
        let started = Instant::now();
        S.add(std::thread::spawn(move || {
            let _cleanup = cleanup;
            assert!(S.sleep_until(Instant::now() + Duration::from_millis(1)));
            assert!(!S.sleep_until(Instant::now() + Duration::from_secs(60)));
        }));
        std::thread::sleep(Duration::from_millis(50));
        assert!(S.end(Duration::from_secs(20)));
        assert!(cleaned.load(Ordering::SeqCst));
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn ending_does_not_wait_forever() {
        static S: Sampling = Sampling::new();
        S.add(std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(3));
        }));
        assert!(!S.end(Duration::from_millis(20)));
    }
}
