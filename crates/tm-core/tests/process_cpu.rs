//! Per-process CPU from the real collector. Its own test binary, so no
//! other test's threads run in this process while it measures.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// One thread of this process spins for the whole test: at the app's usual
/// rates (system values every 100 ms, processes every second) the process
/// uses one core's worth of the machine, not all of it. On Linux sysinfo
/// read about ten times too high (QA 2026-12). The spinning thread itself
/// reads as (nearly) a whole core, however many cores there are.
#[test]
fn process_cpu_is_a_share_of_the_whole_machine_at_the_usual_rates() {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    if cores < 2 {
        return; // nothing to tell apart on one core
    }
    let stop = Arc::new(AtomicBool::new(false));
    let spin = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut x = 0u64;
            while !stop.load(Ordering::Relaxed) {
                x = std::hint::black_box(x.wrapping_add(1));
            }
        })
    };
    let mut c = tm_core::Collector::new().expect("collector should initialise");
    let me = std::process::id();
    let mut seen = Vec::new();
    let mut threads = Vec::new();
    for _ in 0..35 {
        std::thread::sleep(tm_core::MIN_SAMPLE_INTERVAL);
        if let Some(list) = c.sample().processes {
            if let Some(p) = list.iter().find(|p| p.pid == me) {
                seen.push(p.cpu_percent);
                threads.push(p.busiest_thread_percent);
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    spin.join().unwrap();
    // The first list has no earlier one to compare with.
    let last = *seen.last().expect("this process is listed");
    let one_core = 100.0 / cores as f32;
    assert!(
        last > one_core * 0.3 && last < one_core * 1.6 + 5.0,
        "one busy core of {cores} should read about {one_core} %, got {seen:?}"
    );
    if cfg!(any(target_os = "linux", windows)) {
        assert_eq!(threads[0], None, "nothing to compare with yet");
        let thread = threads.last().unwrap().expect("a busy process is known");
        // A busy machine may give the thread less than all of a core.
        assert!(thread > 30.0 && thread <= 100.0, "got {threads:?}");
        let list = c.threads_of(me);
        assert_eq!(list[0].percent, thread, "the busiest first");
    }
}
