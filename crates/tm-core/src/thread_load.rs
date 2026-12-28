//! How busy each process's threads are, so one full thread stands out.
//!
//! A program can be held back by a single thread – a game's main loop, say –
//! while its share of the whole machine looks low: one full core of sixteen
//! is 6 %. The usage per core doesn't always show it either, because the
//! system moves a thread from core to core. So the CPU time of the threads
//! themselves is compared between two readings.
//!
//! Windows lists every thread's times along with the process counters that
//! are read anyway ([`crate::nt_process`]). Linux has one file per thread;
//! only those of processes that use a noticeable part of a core are read.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// One thread at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadTime {
    /// The process it belongs to.
    pub pid: u32,
    /// When it started, in the system's own unit; tells a thread from a
    /// later one with the same id.
    pub started: u64,
    /// Kernel plus user time so far, in 100 ns units.
    pub cpu_time: u64,
}

/// Thread id → the thread.
pub type Threads = HashMap<u32, ThreadTime>;

/// How busy one thread was between two readings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThreadLoad {
    pub thread_id: u32,
    /// Percent of **one** logical processor, 0–100: at 100 the thread can't
    /// get any faster.
    pub percent: f32,
}

/// Processes using less than this much of one logical processor (percent)
/// are not looked into on Linux.
pub const LOOK_INTO_PERCENT: f32 = 5.0;

/// The last two thread readings.
#[derive(Default)]
pub(crate) struct ThreadTracker {
    now: Threads,
    before: Threads,
    /// The processes looked into in `before`: only their threads have
    /// something to compare with.
    known: HashSet<u32>,
    read_at: Option<Instant>,
    elapsed: Duration,
}

impl ThreadTracker {
    /// Takes the next reading, made at `at`.
    pub fn update(&mut self, threads: Threads, at: Instant) {
        self.elapsed = self
            .read_at
            .map_or(Duration::ZERO, |t| at.saturating_duration_since(t));
        self.read_at = Some(at);
        self.before = std::mem::replace(&mut self.now, threads);
        self.known = self.before.values().map(|t| t.pid).collect();
    }

    /// The newest reading.
    pub fn threads(&self) -> &Threads {
        &self.now
    }

    /// How busy thread `id` was; `None` with nothing to compare with.
    fn load(&self, id: u32, t: &ThreadTime) -> Option<f32> {
        // Pid 0 is Windows' idle process: its time is time not used.
        if t.pid == 0 || self.elapsed.is_zero() || !self.known.contains(&t.pid) {
            return None;
        }
        let used = match self.before.get(&id) {
            Some(b) if b.pid == t.pid && b.started == t.started => {
                t.cpu_time.saturating_sub(b.cpu_time)
            }
            // Started since the last reading, and so did all its time.
            _ => t.cpu_time,
        };
        let percent = used as f64 / 1e7 / self.elapsed.as_secs_f64() * 100.0;
        Some(percent.clamp(0.0, 100.0) as f32)
    }

    /// The load of each process's busiest thread, by pid.
    pub fn busiest_per_process(&self) -> HashMap<u32, f32> {
        let mut out: HashMap<u32, f32> = HashMap::new();
        for (id, t) in &self.now {
            if let Some(percent) = self.load(*id, t) {
                let most = out.entry(t.pid).or_insert(0.0);
                *most = most.max(percent);
            }
        }
        out
    }

    /// The threads of process `pid`, the busiest first; empty where unknown.
    pub fn of_process(&self, pid: u32) -> Vec<ThreadLoad> {
        let mut list: Vec<ThreadLoad> = self
            .now
            .iter()
            .filter(|(_, t)| t.pid == pid)
            .filter_map(|(&thread_id, t)| {
                let percent = self.load(thread_id, t)?;
                Some(ThreadLoad { thread_id, percent })
            })
            .collect();
        list.sort_by(|a, b| {
            b.percent
                .total_cmp(&a.percent)
                .then(a.thread_id.cmp(&b.thread_id))
        });
        list
    }
}

/// The name the program gave its thread, if any.
pub fn thread_name(pid: u32, thread_id: u32) -> Option<String> {
    imp::thread_name(pid, thread_id)
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
}

/// The threads of the processes `pids`, read one by one (Linux; elsewhere
/// empty: Windows reads them all at once, see [`crate::nt_process`]).
pub(crate) fn read_processes(pids: impl Iterator<Item = u32>) -> Threads {
    let mut out = Threads::new();
    for pid in pids {
        imp::read_process(pid, &mut out);
    }
    out
}

/// Start time and CPU time (utime + stime), both in clock ticks, of a
/// `/proc/<pid>/task/<tid>/stat` line.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_stat(stat: &str) -> Option<(u64, u64)> {
    // The name (field 2) can hold spaces and parentheses; the fields after
    // the last ')' start with the state (field 3).
    let mut fields = stat[stat.rfind(')')? + 1..].split_whitespace();
    let utime: u64 = fields.nth(11)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    let started: u64 = fields.nth(6)?.parse().ok()?;
    Some((started, utime + stime))
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{ThreadTime, Threads};

    pub fn read_process(pid: u32, out: &mut Threads) {
        // SAFETY: no preconditions.
        let per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let unit = 10_000_000 / u64::try_from(per_second).unwrap_or(100).max(1);
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            return;
        };
        for task in tasks.flatten() {
            let Some(id) = task.file_name().to_str().and_then(|t| t.parse().ok()) else {
                continue;
            };
            // A thread can end between listing and reading; skip it.
            let Ok(stat) = std::fs::read_to_string(task.path().join("stat")) else {
                continue;
            };
            if let Some((started, ticks)) = super::parse_stat(&stat) {
                out.insert(
                    id,
                    ThreadTime {
                        pid,
                        started,
                        cpu_time: ticks * unit,
                    },
                );
            }
        }
    }

    pub fn thread_name(pid: u32, thread_id: u32) -> Option<String> {
        std::fs::read_to_string(format!("/proc/{pid}/task/{thread_id}/comm")).ok()
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::System::Threading::{
        GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
    };

    pub fn read_process(_pid: u32, _out: &mut super::Threads) {}

    pub fn thread_name(_pid: u32, thread_id: u32) -> Option<String> {
        // SAFETY: plain FFI calls; the handle is closed and the text, a
        // NUL-terminated string Windows allocated, freed below.
        unsafe {
            let thread = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, thread_id);
            if thread.is_null() {
                return None;
            }
            let mut text: *mut u16 = std::ptr::null_mut();
            let status = GetThreadDescription(thread, &mut text);
            CloseHandle(thread);
            if status < 0 || text.is_null() {
                return None;
            }
            let mut len = 0;
            while *text.add(len) != 0 {
                len += 1;
            }
            let name = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            Some(name)
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    pub fn read_process(_pid: u32, _out: &mut super::Threads) {}

    pub fn thread_name(_pid: u32, _thread_id: u32) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 10_000_000;

    fn thread(pid: u32, started: u64, cpu_time: u64) -> ThreadTime {
        ThreadTime {
            pid,
            started,
            cpu_time,
        }
    }

    fn tracker(before: Threads, now: Threads, elapsed: Duration) -> ThreadTracker {
        let t0 = Instant::now();
        let mut t = ThreadTracker::default();
        t.update(before, t0);
        assert!(t.busiest_per_process().is_empty(), "nothing to compare yet");
        t.update(now, t0 + elapsed);
        t
    }

    #[test]
    fn one_full_thread_stands_out_among_idle_ones() {
        let t = tracker(
            Threads::from([
                (1, thread(7, 1, 5 * S)),
                (2, thread(7, 1, S)),
                (3, thread(8, 1, 0)),
            ]),
            Threads::from([
                (1, thread(7, 1, 7 * S)),
                (2, thread(7, 1, S + S / 5)),
                (3, thread(8, 1, 0)),
            ]),
            Duration::from_secs(2),
        );
        let busiest = t.busiest_per_process();
        assert_eq!(busiest[&7], 100.0);
        assert_eq!(busiest[&8], 0.0);
        let list = t.of_process(7);
        assert_eq!(list[0].thread_id, 1);
        assert!((list[1].percent - 10.0).abs() < 0.01);
    }

    #[test]
    fn new_threads_count_from_zero_and_reused_ids_are_told_apart() {
        let t = tracker(
            Threads::from([(1, thread(7, 1, 9 * S)), (2, thread(7, 1, 9 * S))]),
            // 2: the id went to a later thread; 3: new.
            Threads::from([
                (1, thread(7, 1, 9 * S)),
                (2, thread(7, 5, S / 2)),
                (3, thread(7, 6, S / 4)),
            ]),
            Duration::from_secs(1),
        );
        let list = t.of_process(7);
        assert_eq!((list[0].thread_id, list[0].percent), (2, 50.0));
        assert_eq!((list[1].thread_id, list[1].percent), (3, 25.0));
    }

    #[test]
    fn unknown_without_an_earlier_look_and_for_the_idle_process() {
        let t = tracker(
            Threads::from([(1, thread(7, 1, 0)), (0, thread(0, 0, 0))]),
            Threads::from([(4, thread(9, 1, 50 * S)), (0, thread(0, 0, S))]),
            Duration::from_secs(1),
        );
        assert!(t.busiest_per_process().is_empty());
        assert!(t.of_process(9).is_empty());
    }

    #[test]
    fn reads_a_stat_line() {
        let line = "42 (a (b) c) R 1 1 1 0 -1 4194304 100 0 0 0 70 30 0 0 20 0 9 0 5555 1 2 3";
        assert_eq!(parse_stat(line), Some((5555, 100)));
        assert_eq!(parse_stat("42 (x) R 1"), None);
    }
}
