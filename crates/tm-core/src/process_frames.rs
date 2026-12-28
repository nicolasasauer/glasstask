//! Frame rate and frame times per program (Windows): how fluently a game
//! runs, and where it stutters.
//!
//! Every time a program hands a finished picture to Windows ("present"),
//! Windows can report it as an event. The time from one present to the next
//! is the frame time (what PresentMon calls `MsBetweenPresents`); from
//! these come the frame rate, the "1 % low" and the longest frame, which
//! show the stutters an average hides.
//!
//! Three sources are listened to (ETW), each only for its one or two
//! present events, so nothing else reaches this program:
//!
//! - `Microsoft-Windows-DXGI`: Direct3D 10 to 12, also Vulkan and OpenGL
//!   where the driver puts them on top of DXGI;
//! - `Microsoft-Windows-D3D9`: Direct3D 9;
//! - `Microsoft-Windows-DxgKrnl`: the graphics kernel, which sees everyone's
//!   presents. Used for programs that show up in neither of the others:
//!   Vulkan and OpenGL directly on the driver.
//!
//! Windows lets only elevated programs listen, so this works in an app run
//! as administrator and in the background service, which hands its readings
//! to the app through a file (as for the network, see
//! [`crate::process_net`]). Elsewhere [`FrameReader::new`] finds no source.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

/// What averages, the 1 % low and the longest frame look back on.
pub const WINDOW_MS: u64 = 60_000;

/// Windows hands events over in batches, up to three seconds after they
/// happened (seen with a game: half of them after 1.8 s, the last after
/// 3.0 s). A reading covers the time up to this long ago, so its events are
/// there: it lags instead of swinging between too few and too many frames.
const LAG_MS: u64 = 3500;

/// A longer gap is a pause (minimised, waiting for input), not a frame.
const PAUSE_MS: f64 = 5000.0;

/// A program counts as drawing steadily – a game, a video, an animation –
/// with at least this many frames in the last [`STEADY_MS`]. Others draw
/// when something changes: their gaps are not stutters.
const STEADY_FRAMES: usize = 100;
const STEADY_MS: u64 = 10_000;

/// Frames kept per window at most (1,000 a second over [`WINDOW_MS`]).
const MAX_FRAMES: usize = 60_000;

/// How fluently one program draws.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessFrames {
    pub pid: u32,
    pub name: String,
    /// Frames per second since the previous reading.
    pub fps: f32,
    /// The longest frame that ended since the previous reading, in
    /// milliseconds; `None` if none did (it stands still).
    pub longest_ms: Option<f32>,
    /// Average frames per second over [`ProcessFrames::span_s`].
    pub average_fps: f32,
    /// The "1 % low": the frame rate of the slowest hundredth of the frames
    /// over the span (their average frame time, as a rate).
    pub low_1_percent_fps: f32,
    /// The longest frame over the span, in milliseconds.
    pub span_longest_ms: f32,
    /// How many seconds the three values above look back: up to a minute,
    /// less for a program that began to draw later.
    pub span_s: f32,
}

/// The programs that draw steadily, at one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FramesSnapshot {
    /// The end of the time covered, a little before the sample's own time.
    pub timestamp_ms: u64,
    /// The highest frame rate first.
    pub programs: Vec<ProcessFrames>,
}

/// Which component reported a present.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Via {
    /// Direct3D: exactly one event per frame.
    Runtime,
    /// The graphics kernel: also sees Direct3D's presents once more.
    Kernel,
}

/// One present: which process, by whom reported, which window (swap chain),
/// and when (milliseconds since the Unix epoch).
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Present {
    pid: u32,
    via: Via,
    chain: u64,
    at_ms: f64,
}

/// The frames of one window: when each ended and how long it took.
#[derive(Default)]
struct Chain {
    last_ms: Option<f64>,
    frames: VecDeque<(f64, f32)>,
}

impl Chain {
    fn add(&mut self, at_ms: f64) {
        if let Some(last) = self.last_ms {
            let took = at_ms - last;
            if took <= 0.0 {
                self.add_late(at_ms);
                return;
            }
            if took <= PAUSE_MS {
                self.frames.push_back((at_ms, took as f32));
                if self.frames.len() > MAX_FRAMES {
                    self.frames.pop_front();
                }
            }
        }
        self.last_ms = Some(at_ms);
    }

    /// A present that arrived after later ones: the frame counted across it
    /// was two, not a long one.
    fn add_late(&mut self, at_ms: f64) {
        let i = self.frames.partition_point(|f| f.0 <= at_ms);
        let Some(&(end, took)) = self.frames.get(i) else {
            return;
        };
        let start = end - f64::from(took);
        // Not the same moment again, within the precision of a frame time.
        if at_ms - start > 0.01 {
            self.frames[i].1 = (end - at_ms) as f32;
            self.frames.insert(i, (at_ms, (at_ms - start) as f32));
        }
    }

    fn since(&self, from_ms: f64) -> impl Iterator<Item = f32> + '_ {
        self.frames
            .iter()
            .rev()
            .take_while(move |f| f.0 > from_ms)
            .map(|f| f.1)
    }
}

/// Turns presents into [`ProcessFrames`].
#[derive(Default)]
struct FrameStats {
    chains: HashMap<(u32, Via, u64), Chain>,
    /// Arrived, but later than the time the last reading covered.
    pending: Vec<Present>,
    /// The end of the time the last reading covered.
    until_ms: Option<u64>,
}

impl FrameStats {
    /// Adds `presents` and reads the time up to [`LAG_MS`] before `now_ms`.
    /// `names` are the running processes to report.
    fn read(
        &mut self,
        presents: Vec<Present>,
        now_ms: u64,
        names: &HashMap<u32, &str>,
    ) -> FramesSnapshot {
        let end = now_ms.saturating_sub(LAG_MS);
        // The first reading, or one after the clock was set back.
        if self.until_ms.is_some_and(|t| t > end + LAG_MS) {
            *self = Self::default();
        }
        let start = self.until_ms.unwrap_or(end.saturating_sub(1000));
        self.pending.extend(presents);
        self.pending.sort_by(|a, b| a.at_ms.total_cmp(&b.at_ms));
        let due = self.pending.partition_point(|p| p.at_ms <= end as f64);
        for p in self.pending.drain(..due) {
            self.chains
                .entry((p.pid, p.via, p.chain))
                .or_default()
                .add(p.at_ms);
        }
        let window = end.saturating_sub(WINDOW_MS) as f64;
        self.chains.retain(|(pid, ..), c| {
            while c.frames.front().is_some_and(|f| f.0 <= window) {
                c.frames.pop_front();
            }
            names.contains_key(pid) && c.last_ms.is_some_and(|t| t > window)
        });
        self.until_ms = Some(end.max(start));

        // Direct3D's own events where a process has them; the kernel's
        // would count the same frames again.
        let runtime: HashSet<u32> = self
            .chains
            .keys()
            .filter(|k| k.1 == Via::Runtime)
            .map(|k| k.0)
            .collect();
        // A program can draw into several windows: the busiest one counts,
        // as their frames mixed would look like twice the rate.
        let steady_from = end.saturating_sub(STEADY_MS) as f64;
        let mut busiest: HashMap<u32, (usize, &Chain)> = HashMap::new();
        for ((pid, via, _), chain) in &self.chains {
            if *via == Via::Kernel && runtime.contains(pid) {
                continue;
            }
            let n = chain.since(steady_from).count();
            if n >= STEADY_FRAMES && busiest.get(pid).is_none_or(|b| b.0 < n) {
                busiest.insert(*pid, (n, chain));
            }
        }
        let secs = (end.saturating_sub(start)) as f64 / 1000.0;
        let mut programs: Vec<ProcessFrames> = busiest
            .into_iter()
            .filter_map(|(pid, (_, chain))| {
                let recent: Vec<f32> = chain.since(start as f64).collect();
                let all = summary(chain.frames.iter().map(|f| f.1).collect())?;
                Some(ProcessFrames {
                    pid,
                    name: names.get(&pid)?.to_string(),
                    fps: if secs > 0.0 {
                        (recent.len() as f64 / secs) as f32
                    } else {
                        all.average_fps
                    },
                    longest_ms: recent.into_iter().reduce(f32::max),
                    average_fps: all.average_fps,
                    low_1_percent_fps: all.low_1_percent_fps,
                    span_longest_ms: all.longest_ms,
                    span_s: all.span_s,
                })
            })
            .collect();
        programs.sort_by(|a, b| {
            b.average_fps
                .total_cmp(&a.average_fps)
                .then(a.pid.cmp(&b.pid))
        });
        FramesSnapshot {
            timestamp_ms: end,
            programs,
        }
    }
}

struct Summary {
    average_fps: f32,
    low_1_percent_fps: f32,
    longest_ms: f32,
    span_s: f32,
}

/// Summarises frame times in milliseconds; `None` without any.
fn summary(mut times: Vec<f32>) -> Option<Summary> {
    let total: f64 = times.iter().map(|&t| f64::from(t)).sum();
    if total <= 0.0 {
        return None;
    }
    let slowest = times.len().div_ceil(100);
    // The slowest hundredth to the front; sorting all isn't needed.
    times.select_nth_unstable_by(slowest - 1, |a, b| b.total_cmp(a));
    let slow = &times[..slowest];
    let slow_total: f64 = slow.iter().map(|&t| f64::from(t)).sum();
    Some(Summary {
        average_fps: (times.len() as f64 * 1000.0 / total) as f32,
        low_1_percent_fps: (slowest as f64 * 1000.0 / slow_total) as f32,
        longest_ms: slow.iter().copied().fold(0.0, f32::max),
        span_s: (total / 1000.0) as f32,
    })
}

/// Windows' own compositor: it presents the whole desktop, not a program.
fn is_compositor(name: &str) -> bool {
    name.eq_ignore_ascii_case("dwm.exe")
}

/// Reads [`FramesSnapshot`]s.
pub struct FrameReader {
    source: imp::Source,
    stats: FrameStats,
    /// When a source that ended was last started again.
    restarted: Option<std::time::Instant>,
}

/// How long to wait before starting an ended source once more.
const RESTART_AFTER: std::time::Duration = std::time::Duration::from_secs(30);

impl FrameReader {
    /// Starts listening, or `None` where this platform or these rights give
    /// no frame times.
    pub fn new() -> Option<Self> {
        Some(Self {
            source: imp::Source::start()?,
            stats: FrameStats::default(),
            restarted: None,
        })
    }

    /// The programs among `processes` that draw steadily, or `None` while
    /// nothing is measured because someone ended the source.
    pub fn read(&mut self, processes: &[crate::ProcessSnapshot]) -> Option<FramesSnapshot> {
        if !self.source.is_alive() {
            if self.restarted.is_some_and(|t| t.elapsed() < RESTART_AFTER) {
                return None;
            }
            self.restarted = Some(std::time::Instant::now());
            self.source = imp::Source::start()?;
            self.stats = FrameStats::default();
        }
        let names = processes
            .iter()
            .filter(|p| !is_compositor(&p.name))
            .map(|p| (p.pid, p.name.as_str()))
            .collect();
        Some(
            self.stats
                .read(self.source.take(), crate::collector::now_ms(), &names),
        )
    }
}

// ---------------------------------------------------------------------------
// The background service's readings, for an app that can't listen itself.

/// File in the service's data folder with its latest reading.
const LIVE_FILE: &str = "process-frames.live";
const LIVE_HEADER: &str = "glasstask-process-frames 1";

/// Writes `reading` for the app to pick up (the background service, once a
/// second).
pub fn write_live(data: &Path, reading: &FramesSnapshot) -> std::io::Result<()> {
    let mut text = format!("{LIVE_HEADER}\n{}\n", reading.timestamp_ms);
    for p in &reading.programs {
        // The name last: it can hold spaces.
        text.push_str(&format!(
            "{} {} {} {} {} {} {} {}\n",
            p.pid,
            p.fps,
            p.longest_ms.unwrap_or(-1.0),
            p.average_fps,
            p.low_1_percent_fps,
            p.span_longest_ms,
            p.span_s,
            p.name.replace(['\n', '\r'], " "),
        ));
    }
    let tmp = data.join(format!("{LIVE_FILE}.tmp"));
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, data.join(LIVE_FILE))
}

/// Removes the service's reading, so the app stops using it at once.
pub fn remove_live(data: &Path) {
    let _ = std::fs::remove_file(data.join(LIVE_FILE));
}

/// The service's latest reading, if it is at most `max_age_ms` old at
/// `now_ms` (on top of the lag every reading has).
pub fn read_live(data: &Path, now_ms: u64, max_age_ms: u64) -> Option<FramesSnapshot> {
    let text = std::fs::read_to_string(data.join(LIVE_FILE)).ok()?;
    let reading = parse_live(&text)?;
    (now_ms.abs_diff(reading.timestamp_ms) <= max_age_ms + LAG_MS).then_some(reading)
}

fn parse_live(text: &str) -> Option<FramesSnapshot> {
    let mut lines = text.lines();
    if lines.next()? != LIVE_HEADER {
        return None;
    }
    let timestamp_ms = lines.next()?.trim().parse().ok()?;
    let program = |line: &str| -> Option<ProcessFrames> {
        let mut parts = line.splitn(8, ' ');
        let pid = parts.next()?.parse().ok()?;
        let mut number = || parts.next()?.parse::<f32>().ok().filter(|v| v.is_finite());
        Some(ProcessFrames {
            pid,
            fps: number()?,
            longest_ms: Some(number()?).filter(|v| *v >= 0.0),
            average_fps: number()?,
            low_1_percent_fps: number()?,
            span_longest_ms: number()?,
            span_s: number()?,
            name: parts.next()?.to_string(),
        })
    };
    Some(FramesSnapshot {
        timestamp_ms,
        programs: lines.filter_map(program).collect(),
    })
}

/// The swap chain and flags of a Direct3D present event: both providers
/// begin with the swap chain's pointer (4 or 8 bytes, as the program's) and
/// the flags. `None` for a present that only asks whether the window is
/// visible (`DXGI_PRESENT_TEST`): it shows no picture.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_runtime_present(data: &[u8], pointer_size: usize) -> Option<u64> {
    const TEST: u32 = 1;
    let chain = pointer(data, 0, pointer_size)?;
    let flags = u32::from_le_bytes(data.get(pointer_size..pointer_size + 4)?.try_into().ok()?);
    (flags & TEST == 0).then_some(chain)
}

/// The window of a graphics kernel `Present` event: `hContext` (4 bytes),
/// then `hWindow` (a pointer).
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_kernel_present(data: &[u8], pointer_size: usize) -> Option<u64> {
    pointer(data, 4, pointer_size)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn pointer(data: &[u8], at: usize, size: usize) -> Option<u64> {
    let mut bytes = [0u8; 8];
    bytes
        .get_mut(..size)?
        .copy_from_slice(data.get(at..at + size)?);
    Some(u64::from_le_bytes(bytes))
}

// ---------------------------------------------------------------------------
// Windows: present events (ETW).

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA,
        ERROR_SUCCESS,
    };
    use windows_sys::Win32::System::Diagnostics::Etw::{
        CloseTrace, ControlTraceW, EnableTraceEx2, OpenTraceW, ProcessTrace, QueryAllTracesW,
        StartTraceW, CONTROLTRACE_HANDLE, ENABLE_TRACE_PARAMETERS,
        ENABLE_TRACE_PARAMETERS_VERSION_2, EVENT_CONTROL_CODE_ENABLE_PROVIDER,
        EVENT_FILTER_DESCRIPTOR, EVENT_FILTER_TYPE_EVENT_ID, EVENT_HEADER_FLAG_32_BIT_HEADER,
        EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES,
        EVENT_TRACE_REAL_TIME_MODE, PROCESSTRACE_HANDLE, PROCESS_TRACE_MODE_EVENT_RECORD,
        PROCESS_TRACE_MODE_REAL_TIME, WNODE_FLAG_TRACED_GUID,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    use super::{Present, Via};

    /// One provider and the events wanted from it.
    struct Provider {
        id: GUID,
        keyword: u64,
        events: &'static [u16],
        via: Via,
    }

    const PROVIDERS: [Provider; 3] = [
        // Microsoft-Windows-DXGI: Present and PresentMultiplaneOverlay,
        // start; keyword "Events".
        Provider {
            id: GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9),
            keyword: 0x2,
            events: &[42, 55],
            via: Via::Runtime,
        },
        // Microsoft-Windows-D3D9: Present, start; keyword "Events".
        Provider {
            id: GUID::from_u128(0x783aca0a_790e_4d7f_8451_aa850511c6b9),
            keyword: 0x2,
            events: &[1],
            via: Via::Runtime,
        },
        // Microsoft-Windows-DxgKrnl: Present; keyword "Present". The
        // provider has hundreds of other, very frequent events: never
        // enable it without the filter below.
        Provider {
            id: GUID::from_u128(0x802ec45a_1e99_4b83_9920_87c98277ba9d),
            keyword: 0x800_0000,
            events: &[184],
            via: Via::Kernel,
        },
    ];

    /// Events kept at most between two readings, should nobody read.
    const MAX_WAITING: usize = 100_000;

    type Shared = Arc<Mutex<Vec<Present>>>;

    pub struct Source {
        waiting: Shared,
        name: Vec<u16>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    // SAFETY: the handles are plain numbers, usable from any thread.
    unsafe impl Send for Source {}

    /// What every session's name begins with.
    const SESSION: &str = "GlassTask frames (";

    fn program_of(path: &std::path::Path) -> Option<String> {
        Some(path.file_stem()?.to_string_lossy().into_owned())
    }

    /// A session name of its own for every source: Windows allows one
    /// session per name, and the app, the service and several MCP servers
    /// can measure at once.
    fn session_name() -> Vec<u16> {
        static COUNT: AtomicU32 = AtomicU32::new(1);
        let program = std::env::current_exe()
            .ok()
            .and_then(|p| program_of(&p))
            .unwrap_or_else(|| "glasstask".into());
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        wide(&format!("{SESSION}{program} {} {n})", std::process::id()))
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// The program and process a session belongs to, from its name.
    pub(super) fn owner(session: &str) -> Option<(&str, u32)> {
        let inner = session.strip_prefix(SESSION)?.strip_suffix(')')?;
        let (rest, n) = inner.rsplit_once(' ')?;
        n.parse::<u32>().ok()?;
        let (program, pid) = rest.rsplit_once(' ')?;
        Some((program, pid.parse().ok()?))
    }

    /// Whether process `pid` still runs `program`. One that may not be
    /// looked at counts as running.
    pub(super) fn is_running(program: &str, pid: u32) -> bool {
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        // SAFETY: the buffer is as long as said; the handle is closed.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return GetLastError() != ERROR_INVALID_PARAMETER;
            }
            let found = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len) != 0;
            CloseHandle(process);
            if !found {
                return true;
            }
        }
        let path = String::from_utf16_lossy(&path[..len as usize]);
        program_of(std::path::Path::new(&path)).is_none_or(|p| p.eq_ignore_ascii_case(program))
    }

    /// Ends the sessions of runs that crashed: Windows keeps a session
    /// until someone stops it, and allows only a limited number.
    fn stop_leftovers() {
        const MOST: usize = 64;
        let mut found: Vec<Box<Properties>> = (0..MOST).map(|_| properties()).collect();
        let mut pointers: Vec<*mut EVENT_TRACE_PROPERTIES> = found
            .iter_mut()
            .map(|p| (&mut **p as *mut Properties).cast())
            .collect();
        let mut count = 0;
        // SAFETY: each pointer is to properties with room for the name.
        let status = unsafe { QueryAllTracesW(pointers.as_mut_ptr(), MOST as u32, &mut count) };
        // With more sessions than asked for, the first ones are filled in.
        if status != ERROR_SUCCESS && status != ERROR_MORE_DATA {
            return;
        }
        for p in found.iter().take(count as usize) {
            let len = p.name.iter().position(|&c| c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&p.name[..len]);
            if owner(&name).is_some_and(|(program, pid)| !is_running(program, pid)) {
                stop(&wide(&name));
            }
        }
    }

    /// Properties with room for the session name behind them.
    #[repr(C)]
    struct Properties {
        props: EVENT_TRACE_PROPERTIES,
        name: [u16; 256],
    }

    fn properties() -> Box<Properties> {
        // SAFETY: all-zero is a valid EVENT_TRACE_PROPERTIES.
        let mut p: Box<Properties> = Box::new(unsafe { std::mem::zeroed() });
        p.props.Wnode.BufferSize = std::mem::size_of::<Properties>() as u32;
        p.props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        p.props.Wnode.ClientContext = 1; // QPC time stamps
        p.props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        p.props.BufferSize = 64; // KB
        p.props.MinimumBuffers = 4;
        p.props.MaximumBuffers = 32;
        p.props.FlushTimer = 1; // second
        p.props.LoggerNameOffset = std::mem::offset_of!(Properties, name) as u32;
        p
    }

    fn stop(name: &[u16]) {
        let mut p = properties();
        // SAFETY: the name is NUL-terminated, the properties sized above.
        unsafe {
            ControlTraceW(
                CONTROLTRACE_HANDLE { Value: 0 },
                name.as_ptr(),
                &mut p.props,
                EVENT_TRACE_CONTROL_STOP,
            );
        }
    }

    /// Turns on `provider` for its present events only.
    fn enable(session: CONTROLTRACE_HANDLE, provider: &Provider) -> bool {
        // EVENT_FILTER_EVENT_ID: FilterIn, a reserved byte, the count, ids.
        let mut ids: Vec<u16> = vec![1, provider.events.len() as u16];
        ids.extend(provider.events);
        let mut filter = EVENT_FILTER_DESCRIPTOR {
            Ptr: ids.as_ptr() as u64,
            Size: std::mem::size_of_val(ids.as_slice()) as u32,
            Type: EVENT_FILTER_TYPE_EVENT_ID,
        };
        // SAFETY: all-zero is a valid ENABLE_TRACE_PARAMETERS.
        let mut parameters: ENABLE_TRACE_PARAMETERS = unsafe { std::mem::zeroed() };
        parameters.Version = ENABLE_TRACE_PARAMETERS_VERSION_2;
        parameters.EnableFilterDesc = &mut filter;
        parameters.FilterDescCount = 1;
        // SAFETY: the session was just started; the filter, its ids and the
        // GUID outlive the call.
        let status = unsafe {
            EnableTraceEx2(
                session,
                &provider.id,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                4, // informational
                provider.keyword,
                0,
                0,
                &parameters,
            )
        };
        status == ERROR_SUCCESS
    }

    impl Source {
        pub fn start() -> Option<Self> {
            stop_leftovers();
            let name = session_name();
            let mut session = CONTROLTRACE_HANDLE { Value: 0 };
            let mut started = || {
                let mut p = properties();
                // SAFETY: as in [stop].
                unsafe { StartTraceW(&mut session, name.as_ptr(), &mut p.props) }
            };
            let mut status = started();
            if status == ERROR_ALREADY_EXISTS {
                // Left behind by a crashed run that had the same process ID.
                stop(&name);
                status = started();
            }
            // ERROR_ACCESS_DENIED without administrator rights.
            if status != ERROR_SUCCESS {
                return None;
            }
            // Each is worth having without the others.
            let enabled = PROVIDERS.iter().filter(|p| enable(session, p)).count();
            if enabled == 0 {
                stop(&name);
                return None;
            }
            let waiting: Shared = Arc::default();
            let context = Arc::into_raw(waiting.clone()) as usize;
            let consumer_name = name.clone();
            let thread = std::thread::Builder::new()
                .name("tm-process-frames".into())
                .spawn(move || consume(consumer_name, context));
            let Ok(thread) = thread else {
                // SAFETY: the reference handed to the thread is taken back.
                drop(unsafe { Arc::from_raw(context as *const Mutex<Vec<Present>>) });
                stop(&name);
                return None;
            };
            Some(Self {
                waiting,
                name,
                thread: Some(thread),
            })
        }

        /// Whether events still come: anyone with the rights can stop the
        /// session.
        pub fn is_alive(&self) -> bool {
            self.thread.as_ref().is_some_and(|t| !t.is_finished())
        }

        /// Processor time used for receiving the events.
        #[cfg(test)]
        pub fn cpu_time(&self) -> std::time::Duration {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Foundation::FILETIME;
            use windows_sys::Win32::System::Threading::GetThreadTimes;
            let thread = self.thread.as_ref().expect("the thread runs");
            let zero = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let mut t = [zero; 4];
            let [created, exited, kernel, user] = &mut t;
            // SAFETY: the thread's handle is valid, the times are writable.
            unsafe { GetThreadTimes(thread.as_raw_handle(), created, exited, kernel, user) };
            let ticks =
                |f: &FILETIME| (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime);
            std::time::Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
        }

        /// Stops the session as another program could.
        #[cfg(test)]
        pub fn stop_from_outside(&self) {
            stop(&self.name);
        }

        pub fn take(&mut self) -> Vec<Present> {
            std::mem::take(&mut *self.waiting.lock().unwrap_or_else(|e| e.into_inner()))
        }
    }

    impl Drop for Source {
        fn drop(&mut self) {
            stop(&self.name); // ends ProcessTrace on the thread
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// Reads the session's events until it is stopped. `context` is a
    /// reference to the shared list, given up when done.
    fn consume(mut name: Vec<u16>, context: usize) {
        // SAFETY: all-zero is a valid EVENT_TRACE_LOGFILEW.
        let mut log: EVENT_TRACE_LOGFILEW = unsafe { std::mem::zeroed() };
        log.LoggerName = name.as_mut_ptr();
        log.Anonymous1.ProcessTraceMode =
            PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        log.Anonymous2.EventRecordCallback = Some(on_event);
        log.Context = context as *mut _;
        // SAFETY: `log` and the name live until ProcessTrace returns.
        unsafe {
            let handle: PROCESSTRACE_HANDLE = OpenTraceW(&mut log);
            if handle.Value != u64::MAX {
                ProcessTrace(&handle, 1, std::ptr::null(), std::ptr::null());
                CloseTrace(handle);
            }
            drop(Arc::from_raw(context as *const Mutex<Vec<Present>>));
        }
    }

    /// 1601 to 1970 in the 100 ns steps of Windows' file times.
    const UNIX_EPOCH: i64 = 116_444_736_000_000_000;

    unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
        // SAFETY: ETW passes a valid record for the duration of the call;
        // its context is the list kept alive by [consume].
        let record = unsafe { &*record };
        let header = &record.EventHeader;
        let a = &header.ProviderId;
        let Some(provider) = PROVIDERS.iter().find(|p| {
            let b = &p.id;
            (a.data1, a.data2, a.data3, a.data4) == (b.data1, b.data2, b.data3, b.data4)
        }) else {
            return;
        };
        if !provider.events.contains(&header.EventDescriptor.Id) || record.UserData.is_null() {
            return;
        }
        // SAFETY: UserData holds UserDataLength bytes.
        let data = unsafe {
            std::slice::from_raw_parts(record.UserData as *const u8, record.UserDataLength as usize)
        };
        let pointer_size = if u32::from(header.Flags) & EVENT_HEADER_FLAG_32_BIT_HEADER != 0 {
            4
        } else {
            8
        };
        let chain = match provider.via {
            Via::Runtime => super::parse_runtime_present(data, pointer_size),
            Via::Kernel => super::parse_kernel_present(data, pointer_size),
        };
        let Some(chain) = chain else {
            return;
        };
        let present = Present {
            pid: header.ProcessId,
            via: provider.via,
            chain,
            at_ms: (header.TimeStamp - UNIX_EPOCH) as f64 / 10_000.0,
        };
        // SAFETY: see above.
        let waiting = unsafe { &*(record.UserContext as *const Mutex<Vec<Present>>) };
        let mut waiting = waiting.lock().unwrap_or_else(|e| e.into_inner());
        if waiting.len() < MAX_WAITING {
            waiting.push(present);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Present;

    pub struct Source;

    impl Source {
        pub fn start() -> Option<Self> {
            None
        }

        pub fn is_alive(&self) -> bool {
            false
        }

        pub fn take(&mut self) -> Vec<Present> {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_000_000;

    /// Presents of `pid` with the given frame times, the first at `from`.
    fn presents(pid: u32, via: Via, chain: u64, from: u64, times: &[f64]) -> Vec<Present> {
        let mut at_ms = from as f64;
        let mut out = vec![Present {
            pid,
            via,
            chain,
            at_ms,
        }];
        for t in times {
            at_ms += t;
            out.push(Present { at_ms, ..out[0] });
        }
        out
    }

    fn game() -> HashMap<u32, &'static str> {
        HashMap::from([(7, "game.exe")])
    }

    #[test]
    fn a_stutter_shows_in_the_low_and_the_longest_frame_not_in_the_average() {
        // 100 fps for 30 s with one frame of 250 ms.
        let mut times = vec![10.0; 3000];
        times[2900] = 250.0;
        let s = summary(times.iter().map(|&t| t as f32).collect()).unwrap();
        assert!((s.average_fps - 99.2).abs() < 0.1, "{}", s.average_fps);
        assert_eq!(s.longest_ms, 250.0);
        // The slowest 30 frames: one of 250 ms, 29 of 10 ms → 18 ms.
        assert!((s.low_1_percent_fps - 55.6).abs() < 0.1);
        assert!((s.span_s - 30.24).abs() < 0.01);
        assert!(summary(Vec::new()).is_none());
        // Fewer than a hundred frames: the slowest one.
        assert_eq!(summary(vec![10.0, 20.0]).unwrap().low_1_percent_fps, 50.0);
    }

    #[test]
    fn a_reading_covers_the_time_since_the_last_one() {
        let mut stats = FrameStats::default();
        let mut all = presents(7, Via::Runtime, 1, T0, &[20.0; 1000]); // 20 s
                                                                       // A stutter in second 11 (frames 500 to 550).
        for p in &mut all[525..] {
            p.at_ms += 180.0;
        }
        let read = |stats: &mut FrameStats, p: Vec<Present>, at: u64| {
            stats.read(p, T0 + at + LAG_MS, &game())
        };
        let (first, rest) = all.split_at(501);
        read(&mut stats, first.to_vec(), 10_000);
        // Everything has arrived, but only a second is due each time.
        let r = read(&mut stats, rest.to_vec(), 11_000);
        assert_eq!(r.timestamp_ms, T0 + 11_000);
        let g = &r.programs[0];
        assert_eq!((g.pid, g.name.as_str()), (7, "game.exe"));
        assert_eq!(g.fps, 41.0, "9 frames lost to the stutter");
        assert_eq!(g.longest_ms, Some(200.0));
        let r = read(&mut stats, Vec::new(), 12_000);
        let g = &r.programs[0];
        assert_eq!(g.fps, 50.0);
        assert_eq!(g.longest_ms, Some(20.0));
        assert_eq!(g.span_longest_ms, 200.0, "still within the minute");
    }

    #[test]
    fn a_frozen_game_reads_zero_then_shows_the_long_frame() {
        let mut stats = FrameStats::default();
        let mut times = vec![10.0; 1000];
        times.push(3000.0);
        times.extend([10.0; 100]);
        let all = presents(7, Via::Runtime, 1, T0, &times);
        stats.read(all, T0 + 10_000 + LAG_MS, &game());
        let r = stats.read(Vec::new(), T0 + 12_000 + LAG_MS, &game());
        assert_eq!((r.programs[0].fps, r.programs[0].longest_ms), (0.0, None));
        let r = stats.read(Vec::new(), T0 + 13_500 + LAG_MS, &game());
        assert_eq!(r.programs[0].longest_ms, Some(3000.0));
    }

    #[test]
    fn a_pause_is_not_a_frame() {
        let mut stats = FrameStats::default();
        let mut times = vec![10.0; 1000];
        times.push(20_000.0);
        times.extend([10.0; 300]);
        let all = presents(7, Via::Runtime, 1, T0, &times);
        let r = stats.read(all, T0 + 33_000 + LAG_MS, &game());
        assert_eq!(r.programs[0].span_longest_ms, 10.0);
        assert!((r.programs[0].average_fps - 100.0).abs() < 0.01);
    }

    #[test]
    fn direct3d_frames_are_not_counted_again_from_the_kernel() {
        let mut stats = FrameStats::default();
        let names = HashMap::from([(7, "d3d.exe"), (8, "vulkan.exe")]);
        let mut all = presents(7, Via::Runtime, 1, T0, &[10.0; 1000]);
        all.extend(presents(7, Via::Kernel, 5, T0 + 1, &[5.0; 2000]));
        all.extend(presents(8, Via::Kernel, 6, T0, &[20.0; 500]));
        let r = stats.read(all, T0 + 10_000 + LAG_MS, &names);
        let fps: Vec<_> = r
            .programs
            .iter()
            .map(|p| (p.name.as_str(), p.average_fps.round()))
            .collect();
        assert_eq!(fps, [("d3d.exe", 100.0), ("vulkan.exe", 50.0)]);
    }

    #[test]
    fn several_windows_are_not_mixed_and_quiet_programs_left_out() {
        let mut stats = FrameStats::default();
        let names = HashMap::from([(7, "game.exe"), (9, "editor.exe")]);
        let mut all = presents(7, Via::Runtime, 1, T0, &[10.0; 1000]);
        all.extend(presents(7, Via::Runtime, 2, T0 + 3, &[20.0; 500]));
        // A blinking cursor.
        all.extend(presents(9, Via::Runtime, 1, T0, &[500.0; 20]));
        let r = stats.read(all, T0 + 10_000 + LAG_MS, &names);
        assert_eq!(r.programs.len(), 1);
        assert!((r.programs[0].average_fps - 100.0).abs() < 0.01);
        // Ended: gone from the next reading, and forgotten.
        let r = stats.read(Vec::new(), T0 + 11_000 + LAG_MS, &HashMap::new());
        assert!(r.programs.is_empty());
        assert!(stats.chains.is_empty());
    }

    #[test]
    fn the_clock_set_back_starts_afresh() {
        let mut stats = FrameStats::default();
        let all = presents(7, Via::Runtime, 1, T0, &[10.0; 1000]);
        stats.read(all, T0 + 10_000 + LAG_MS, &game());
        let back = T0 - 500_000;
        let all = presents(7, Via::Runtime, 1, back, &[20.0; 500]);
        let r = stats.read(all, back + 10_000 + LAG_MS, &game());
        assert_eq!(r.timestamp_ms, back + 10_000);
        assert!((r.programs[0].average_fps - 50.0).abs() < 0.01);
    }

    #[test]
    fn present_events_name_their_window() {
        // Direct3D, 64-bit: swap chain, flags, sync interval.
        let mut e = vec![0u8; 24];
        e[..8].copy_from_slice(&0x1234_5678_9abcu64.to_le_bytes());
        assert_eq!(parse_runtime_present(&e, 8), Some(0x1234_5678_9abc));
        e[8] = 1; // DXGI_PRESENT_TEST
        assert_eq!(parse_runtime_present(&e, 8), None);
        // A 32-bit game.
        let mut e = vec![0u8; 20];
        e[..4].copy_from_slice(&77u32.to_le_bytes());
        assert_eq!(parse_runtime_present(&e, 4), Some(77));
        assert_eq!(parse_runtime_present(&e[..6], 4), None);
        // The kernel: context, window.
        let mut e = vec![0u8; 44];
        e[4..12].copy_from_slice(&0xbeefu64.to_le_bytes());
        assert_eq!(parse_kernel_present(&e, 8), Some(0xbeef));
        assert_eq!(parse_kernel_present(&e[..8], 8), None);
    }

    #[test]
    fn the_services_reading_goes_through_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let program = |pid, name: &str, longest_ms| ProcessFrames {
            pid,
            name: name.into(),
            fps: 59.5,
            longest_ms,
            average_fps: 60.0,
            low_1_percent_fps: 41.25,
            span_longest_ms: 88.5,
            span_s: 60.0,
        };
        let reading = FramesSnapshot {
            timestamp_ms: 10_000,
            programs: vec![
                program(42, "My Game.exe", Some(17.0)),
                program(43, "b.exe", None),
            ],
        };
        write_live(dir.path(), &reading).unwrap();
        assert_eq!(read_live(dir.path(), 12_000, 3000), Some(reading));
        assert_eq!(read_live(dir.path(), 20_000, 3000), None, "too old");
        remove_live(dir.path());
        assert_eq!(read_live(dir.path(), 10_000, 3000), None);
        assert!(parse_live("something else\n1\n").is_none());
    }

    #[test]
    fn an_event_that_arrives_late_splits_the_frame_it_belongs_to() {
        let mut stats = FrameStats::default();
        let mut events = presents(7, Via::Runtime, 1, T0, &[10.0; 1000]);
        let late: Vec<_> = events.drain(500..503).collect();
        let now = T0 + 10_000 + LAG_MS;
        let r = stats.read(events, now, &game());
        assert_eq!(r.programs[0].span_longest_ms, 40.0, "a gap so far");
        let r = stats.read(late, now + 1000, &game());
        assert!((r.programs[0].span_longest_ms - 10.0).abs() < 0.1);
        assert!((r.programs[0].average_fps - 100.0).abs() < 0.1);
        // The same event once more changes nothing.
        let again = presents(7, Via::Runtime, 1, T0 + 5000, &[]);
        let r = stats.read(again, now + 2000, &game());
        assert!((r.programs[0].average_fps - 100.0).abs() < 0.1);
    }

    /// Several MCP servers (one per assistant session), the app and the
    /// service measure at once; a crashed one leaves nothing behind.
    #[cfg(windows)]
    #[test]
    fn sources_do_not_end_each_other_and_an_ended_one_starts_again() {
        let me = std::process::id();
        assert_eq!(
            imp::owner(&format!("GlassTask frames (tm mcp {me} 3)")),
            Some(("tm mcp", me))
        );
        assert_eq!(imp::owner("GlassTask network (tm-mcp)"), None);
        assert!(!imp::is_running("no-such-program", me), "the ID was reused");
        let Some(mut first) = FrameReader::new() else {
            eprintln!("skipped: no administrator rights");
            return;
        };
        let _second = FrameReader::new().expect("a second session");
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(first.read(&[]).is_some(), "still measuring");
        first.source.stop_from_outside();
        for _ in 0..50 {
            if !first.source.is_alive() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(!first.source.is_alive());
        assert!(first.read(&[]).is_some(), "started again at once");
        assert!(first.source.is_alive());
        // Ended again right away: not available, rather than no programs.
        first.source.stop_from_outside();
        for _ in 0..50 {
            if !first.source.is_alive() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(first.read(&[]), None);
    }

    /// One test at a time draws: a program's busiest window counts.
    #[cfg(windows)]
    static DRAWING: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// What receiving the events costs, with far more of them than any game
    /// draws. Shown in the output of a passing test, too.
    #[cfg(windows)]
    #[test]
    fn receiving_the_events_costs_next_to_nothing() {
        use std::io::Write;
        use std::time::{Duration, Instant};
        let _drawing = DRAWING.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mut source) = imp::Source::start() else {
            eprintln!("skipped: no administrator rights");
            return;
        };
        let Some(window) = test_window::Window::new() else {
            eprintln!("skipped: no desktop to draw on");
            return;
        };
        let started = Instant::now();
        let mut presented = 0u32;
        while started.elapsed() < Duration::from_secs(4) {
            window.present();
            presented += 1;
        }
        std::thread::sleep(Duration::from_millis(LAG_MS));
        let events = source.take().len();
        let cpu = source.cpu_time();
        let each = cpu.as_secs_f64() * 1e6 / events.max(1) as f64;
        let _ = writeln!(
            std::io::stderr(),
            "present events: {presented} presented, {events} received, {cpu:?} CPU, {each:.2} µs each"
        );
        assert!(events > 0);
        // 300 a second at 30 µs each would be 1 % of one core.
        assert!(each < 30.0, "{each} µs per event");
    }

    /// Draws into a real window with a deliberate stutter and measures it.
    /// Needs administrator rights and a desktop; skipped without.
    #[cfg(windows)]
    #[test]
    fn measures_a_real_programs_frames_and_its_stutter() {
        use std::time::{Duration, Instant};
        let _drawing = DRAWING.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mut reader) = FrameReader::new() else {
            eprintln!("skipped: no administrator rights");
            return;
        };
        let Some(window) = test_window::Window::new() else {
            eprintln!("skipped: no desktop to draw on");
            return;
        };
        // The same measurement with a stopwatch, to compare with.
        let started = Instant::now();
        let mut last = Instant::now();
        let mut longest = 0f32;
        let mut frames = 0;
        while started.elapsed() < Duration::from_secs(8) {
            std::thread::sleep(if frames == 150 {
                Duration::from_millis(400)
            } else {
                Duration::from_millis(15)
            });
            let now = Instant::now();
            window.present();
            if frames > 0 {
                longest = longest.max((now - last).as_secs_f32() * 1000.0);
            }
            last = now;
            frames += 1;
        }
        let fps = frames as f32 / started.elapsed().as_secs_f32();
        std::thread::sleep(Duration::from_millis(LAG_MS + 1000));
        let waiting = reader.source.take();
        for via in [Via::Runtime, Via::Kernel] {
            let mine = |p: &&Present| p.via == via && p.pid == std::process::id();
            eprintln!("{via:?}: {} presents", waiting.iter().filter(mine).count());
        }
        let names = HashMap::from([(std::process::id(), "me.exe")]);
        let r = reader
            .stats
            .read(waiting, crate::collector::now_ms(), &names);
        eprintln!("presented {frames} frames, {fps} fps, longest {longest} ms: {r:?}");
        let p = r.programs.first().expect("this program draws steadily");
        assert!((p.average_fps - fps).abs() < fps * 0.05);
        assert!((p.span_longest_ms - longest).abs() < 20.0);
        assert!(p.low_1_percent_fps < p.average_fps);
    }

    /// A window with a Direct3D 11 swap chain on the software renderer.
    #[cfg(windows)]
    mod test_window {
        use windows::core::{w, Interface};
        use windows::Win32::Foundation::{HMODULE, HWND};
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
        };
        use windows::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
        };
        use windows::Win32::Graphics::Dxgi::{
            IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC1,
            DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
        };

        pub struct Window {
            hwnd: HWND,
            chain: IDXGISwapChain1,
        }

        impl Window {
            pub fn new() -> Option<Self> {
                // SAFETY: plain calls with valid arguments; "STATIC" is a
                // window class every process has.
                unsafe {
                    let hwnd = CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        w!("STATIC"),
                        w!("frames test"),
                        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                        0,
                        0,
                        320,
                        240,
                        None,
                        None,
                        None,
                        None,
                    )
                    .ok()?;
                    let mut device: Option<ID3D11Device> = None;
                    D3D11CreateDevice(
                        None,
                        D3D_DRIVER_TYPE_WARP,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        None,
                    )
                    .ok()?;
                    let device = device?;
                    let factory: IDXGIFactory2 = device
                        .cast::<IDXGIDevice>()
                        .ok()?
                        .GetAdapter()
                        .ok()?
                        .GetParent()
                        .ok()?;
                    let desc = DXGI_SWAP_CHAIN_DESC1 {
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: 2,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                        ..Default::default()
                    };
                    let chain = factory
                        .CreateSwapChainForHwnd(&device, hwnd, &desc, None, None)
                        .ok()?;
                    Some(Self { hwnd, chain })
                }
            }

            pub fn present(&self) {
                // SAFETY: the swap chain is alive.
                unsafe {
                    let _ = self.chain.Present(0, DXGI_PRESENT(0));
                }
            }
        }

        impl Drop for Window {
            fn drop(&mut self) {
                // SAFETY: created in [Window::new] on this thread.
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
        }
    }
}
