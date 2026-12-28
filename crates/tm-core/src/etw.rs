//! Listening to events of Windows' own components (ETW): the sessions
//! behind the network traffic, disk traffic and frame times per process.
//!
//! Windows allows one session per name, and the app, the background service
//! and several MCP servers (one per assistant session) can listen at once.
//! So every [`Session`] has a name of its own, with the process it belongs
//! to: a second program never takes over the session of the first.
//!
//! A session outlives its process. It is ended when the [`Session`] is
//! dropped; those of programs that crashed are ended at the next start of
//! any session ([`stop_leftovers`]).
//!
//! The number of sessions is limited: 64 on most systems, eight per
//! provider, and eight with the kernel's own events (disk traffic), of
//! which Windows reserves two. A session that finds no room doesn't start.

use std::time::{Duration, Instant};

/// How long to wait before starting an ended source once more.
const RESTART_AFTER: Duration = Duration::from_secs(30);

/// When to start a source again whose session someone else ended: at once
/// the first time, then not more often than every [`RESTART_AFTER`].
#[derive(Default)]
pub(crate) struct Restarts {
    last: Option<Instant>,
}

impl Restarts {
    /// Whether to try now; counts as a try if so.
    pub fn due(&mut self) -> bool {
        if self.last.is_some_and(|t| t.elapsed() < RESTART_AFTER) {
            return false;
        }
        self.last = Some(Instant::now());
        true
    }
}

#[cfg(windows)]
pub(crate) use windows_only::*;

#[cfg(windows)]
mod windows_only {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA,
        ERROR_SUCCESS, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Diagnostics::Etw::{
        CloseTrace, ControlTraceW, OpenTraceW, ProcessTrace, QueryAllTracesW, StartTraceW,
        CONTROLTRACE_HANDLE, EVENT_HEADER_FLAG_32_BIT_HEADER, EVENT_RECORD,
        EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_FLAG, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES,
        EVENT_TRACE_REAL_TIME_MODE, EVENT_TRACE_SYSTEM_LOGGER_MODE, PROCESSTRACE_HANDLE,
        PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, WNODE_FLAG_TRACED_GUID,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// What a [`Session`] listens to and what it keeps of it.
    pub(crate) trait Listener: 'static {
        /// Names the session and its thread.
        const KIND: &'static str;
        /// The kernel's own events to listen to (disk traffic), if any.
        const KERNEL_EVENTS: EVENT_TRACE_FLAG = 0;
        /// What is taken from one event.
        type Item;
        /// What is kept until [`Session::take`].
        type Kept: Default + Send + 'static;

        /// Turns on the providers; `false` if there is nothing to hear.
        fn enable(session: CONTROLTRACE_HANDLE) -> bool;
        /// What `event` says, `None` for one that isn't wanted.
        fn parse(event: &Event) -> Option<Self::Item>;
        fn keep(kept: &mut Self::Kept, item: Self::Item);
    }

    /// One event as [`Listener::parse`] gets it.
    pub(crate) struct Event<'a> {
        record: &'a EVENT_RECORD,
        pub data: &'a [u8],
    }

    impl Event<'_> {
        pub fn is_from(&self, provider: &GUID) -> bool {
            let (a, b) = (&self.record.EventHeader.ProviderId, provider);
            (a.data1, a.data2, a.data3, a.data4) == (b.data1, b.data2, b.data3, b.data4)
        }

        pub fn id(&self) -> u16 {
            self.record.EventHeader.EventDescriptor.Id
        }

        pub fn opcode(&self) -> u8 {
            self.record.EventHeader.EventDescriptor.Opcode
        }

        /// The process on whose thread the event was written.
        pub fn pid(&self) -> u32 {
            self.record.EventHeader.ProcessId
        }

        /// 100 ns steps since 1601.
        pub fn time(&self) -> i64 {
            self.record.EventHeader.TimeStamp
        }

        /// Bytes per pointer in the event's data.
        pub fn pointer_size(&self) -> usize {
            let flags = u32::from(self.record.EventHeader.Flags);
            if flags & EVENT_HEADER_FLAG_32_BIT_HEADER != 0 {
                4
            } else {
                8
            }
        }
    }

    /// A running session of this program, ended when dropped.
    pub(crate) struct Session<L: Listener> {
        kept: Arc<Mutex<L::Kept>>,
        name: Vec<u16>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl<L: Listener> Session<L> {
        /// Starts listening, or `None` without the rights or without room
        /// for another session.
        pub fn start() -> Option<Self> {
            stop_leftovers();
            let name = session_name(L::KIND);
            let mut session = CONTROLTRACE_HANDLE { Value: 0 };
            let mut started = || {
                let mut p = properties(L::KERNEL_EVENTS);
                // SAFETY: as in [stop].
                unsafe { StartTraceW(&mut session, name.as_ptr(), &mut p.props) }
            };
            let mut status = started();
            if status == ERROR_ALREADY_EXISTS {
                // Left behind by a crashed run that had the same process ID.
                stop(&name);
                status = started();
            }
            // ERROR_ACCESS_DENIED without administrator rights,
            // ERROR_NO_SYSTEM_RESOURCES with too many sessions.
            if status != ERROR_SUCCESS {
                return None;
            }
            if !L::enable(session) {
                stop(&name);
                return None;
            }
            let kept: Arc<Mutex<L::Kept>> = Arc::default();
            let context = Arc::into_raw(kept.clone()) as usize;
            let consumer_name = name.clone();
            let thread = std::thread::Builder::new()
                .name(format!("tm-process-{}", L::KIND))
                .spawn(move || consume::<L>(consumer_name, context));
            let Ok(thread) = thread else {
                // SAFETY: the reference handed to the thread is taken back.
                drop(unsafe { Arc::from_raw(context as *const Mutex<L::Kept>) });
                stop(&name);
                return None;
            };
            Some(Self {
                kept,
                name,
                thread: Some(thread),
            })
        }

        /// Whether events still come: anyone with the rights can stop the
        /// session.
        pub fn is_alive(&self) -> bool {
            self.thread.as_ref().is_some_and(|t| !t.is_finished())
        }

        /// What was kept since the last call.
        pub fn take(&mut self) -> L::Kept {
            std::mem::take(&mut *self.kept.lock().unwrap_or_else(|e| e.into_inner()))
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

        /// Stops the session as another program could, and waits until this
        /// one has noticed.
        #[cfg(test)]
        pub fn stop_from_outside(&self) {
            stop(&self.name);
            for _ in 0..50 {
                if !self.is_alive() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            panic!("the session still runs");
        }
    }

    impl<L: Listener> Drop for Session<L> {
        fn drop(&mut self) {
            stop(&self.name); // ends ProcessTrace on the thread
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// Reads the session's events until it is stopped. `context` is a
    /// reference to what is kept, given up when done.
    fn consume<L: Listener>(mut name: Vec<u16>, context: usize) {
        // SAFETY: all-zero is a valid EVENT_TRACE_LOGFILEW.
        let mut log: EVENT_TRACE_LOGFILEW = unsafe { std::mem::zeroed() };
        log.LoggerName = name.as_mut_ptr();
        log.Anonymous1.ProcessTraceMode =
            PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        log.Anonymous2.EventRecordCallback = Some(on_event::<L>);
        log.Context = context as *mut _;
        // SAFETY: `log` and the name live until ProcessTrace returns.
        unsafe {
            let handle: PROCESSTRACE_HANDLE = OpenTraceW(&mut log);
            if handle.Value != u64::MAX {
                ProcessTrace(&handle, 1, std::ptr::null(), std::ptr::null());
                CloseTrace(handle);
            }
            drop(Arc::from_raw(context as *const Mutex<L::Kept>));
        }
    }

    unsafe extern "system" fn on_event<L: Listener>(record: *mut EVENT_RECORD) {
        // SAFETY: ETW passes a valid record for the duration of the call.
        let record = unsafe { &*record };
        if record.UserData.is_null() {
            return;
        }
        // SAFETY: UserData holds UserDataLength bytes.
        let data = unsafe {
            std::slice::from_raw_parts(record.UserData as *const u8, record.UserDataLength as usize)
        };
        let Some(item) = L::parse(&Event { record, data }) else {
            return;
        };
        // SAFETY: the context is what is kept, alive until [consume] ends.
        let kept = unsafe { &*(record.UserContext as *const Mutex<L::Kept>) };
        L::keep(&mut kept.lock().unwrap_or_else(|e| e.into_inner()), item);
    }

    /// Properties with room for the session name behind them.
    #[repr(C)]
    struct Properties {
        props: EVENT_TRACE_PROPERTIES,
        name: [u16; 256],
    }

    fn properties(kernel_events: EVENT_TRACE_FLAG) -> Box<Properties> {
        // SAFETY: all-zero is a valid EVENT_TRACE_PROPERTIES.
        let mut p: Box<Properties> = Box::new(unsafe { std::mem::zeroed() });
        p.props.Wnode.BufferSize = std::mem::size_of::<Properties>() as u32;
        p.props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        p.props.Wnode.ClientContext = 1; // QPC time stamps
        p.props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        p.props.BufferSize = 64; // KB
        p.props.MinimumBuffers = 4;
        p.props.MaximumBuffers = 32;
        if kernel_events != 0 {
            // A private session of the kernel's own events (Windows 8 and
            // later), so the one "NT Kernel Logger" stays free for others.
            p.props.LogFileMode |= EVENT_TRACE_SYSTEM_LOGGER_MODE;
            p.props.EnableFlags = kernel_events;
            p.props.MaximumBuffers = 64;
        }
        p.props.FlushTimer = 1; // second
        p.props.LoggerNameOffset = std::mem::offset_of!(Properties, name) as u32;
        p
    }

    fn stop(name: &[u16]) {
        let mut p = properties(0);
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

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn program_of(path: &std::path::Path) -> Option<String> {
        Some(path.file_stem()?.to_string_lossy().into_owned())
    }

    /// `GlassTask <kind> (<program> <process ID> <number>)`.
    fn session_name(kind: &str) -> Vec<u16> {
        static COUNT: AtomicU32 = AtomicU32::new(1);
        let program = std::env::current_exe()
            .ok()
            .and_then(|p| program_of(&p))
            .unwrap_or_else(|| "glasstask".into());
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        wide(&format!(
            "GlassTask {kind} ({program} {} {n})",
            std::process::id()
        ))
    }

    /// Whom a session belongs to, from its name.
    #[derive(Debug, PartialEq)]
    enum Owner<'a> {
        Process(&'a str, u32),
        /// Versions up to 1.3 named their network and disk sessions after
        /// the program only, and left them running when they closed.
        Program(&'a str),
    }

    fn owner(session: &str) -> Option<Owner<'_>> {
        let numbered = |rest: &'_ str| -> Option<(usize, u32)> {
            let (rest, n) = rest.rsplit_once(' ')?;
            n.parse::<u32>().ok()?;
            let (program, pid) = rest.rsplit_once(' ')?;
            Some((program.len(), pid.parse().ok()?))
        };
        if let Some(rest) = session.strip_prefix("GlassTask ") {
            let (_, inner) = rest.strip_suffix(')')?.split_once(" (")?;
            if let Some((len, pid)) = numbered(inner) {
                return Some(Owner::Process(&inner[..len], pid));
            }
        }
        [
            "GlassTask network (",
            "GlassTask disk (",
            "Afterlag network (",
            "Afterlag disk (",
        ]
        .iter()
        .find_map(|p| session.strip_prefix(p)?.strip_suffix(')'))
        .map(Owner::Program)
    }

    /// Whether process `pid` still runs `program`. One that may not be
    /// looked at counts as running.
    fn is_running(program: &str, pid: u32) -> bool {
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

    /// Whether any process other than this one runs `program`. Yes if the
    /// processes can't be listed.
    fn runs_elsewhere(program: &str) -> bool {
        // SAFETY: the entry's size is set as required; the handle is closed.
        unsafe {
            let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if list == INVALID_HANDLE_VALUE {
                return true;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut found = false;
            let mut more = Process32FirstW(list, &mut entry) != 0;
            while more && !found {
                let file = &entry.szExeFile;
                let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
                let file = String::from_utf16_lossy(&file[..len]);
                found = entry.th32ProcessID != std::process::id()
                    && program_of(std::path::Path::new(&file))
                        .is_some_and(|p| p.eq_ignore_ascii_case(program));
                more = Process32NextW(list, &mut entry) != 0;
            }
            CloseHandle(list);
            found
        }
    }

    /// Ends the sessions of runs that crashed: Windows keeps a session
    /// until someone stops it, and allows only a limited number.
    fn stop_leftovers() {
        const MOST: usize = 64;
        let mut found: Vec<Box<Properties>> = (0..MOST).map(|_| properties(0)).collect();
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
            let in_use = match owner(&name) {
                Some(Owner::Process(program, pid)) => is_running(program, pid),
                Some(Owner::Program(program)) => runs_elsewhere(program),
                None => true, // not ours
            };
            if !in_use {
                stop(&wide(&name));
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_sessions_name_says_whose_it_is() {
            assert_eq!(
                owner("GlassTask frames (tm mcp 42 3)"),
                Some(Owner::Process("tm mcp", 42))
            );
            assert_eq!(
                owner("GlassTask network (tm-mcp)"),
                Some(Owner::Program("tm-mcp"))
            );
            assert_eq!(
                owner("Afterlag disk (a program)"),
                Some(Owner::Program("a program"))
            );
            assert_eq!(owner("NT Kernel Logger"), None);
            assert_eq!(owner("GlassTask"), None);
        }

        #[test]
        fn a_process_is_known_by_its_id_and_program() {
            let me = std::process::id();
            let program = program_of(&std::env::current_exe().unwrap()).unwrap();
            assert!(is_running(&program, me));
            assert!(!is_running("no-such-program", me), "the ID was reused");
            assert!(!runs_elsewhere("no-such-program"));
            assert!(runs_elsewhere("svchost"));
        }

        /// Needs administrator rights; skipped without.
        #[test]
        fn only_sessions_nobody_uses_are_ended() {
            let start = |name: &str| {
                let mut session = CONTROLTRACE_HANDLE { Value: 0 };
                let mut p = properties(0);
                // SAFETY: as in [stop].
                unsafe { StartTraceW(&mut session, wide(name).as_ptr(), &mut p.props) }
            };
            let me = std::process::id();
            let program = program_of(&std::env::current_exe().unwrap()).unwrap();
            let crashed = format!("GlassTask network (no-such-program {me} 1)");
            let old = "GlassTask disk (no-such-program)".to_string();
            let mine = format!("GlassTask network ({program} {me} 1000000)");
            let old_in_use = "GlassTask network (svchost)".to_string();
            if start(&crashed) != ERROR_SUCCESS {
                eprintln!("skipped: no administrator rights");
                return;
            }
            for name in [&old, &mine, &old_in_use] {
                assert_eq!(start(name), ERROR_SUCCESS, "{name}");
            }
            stop_leftovers();
            // Starting a session that still runs is refused.
            let left: Vec<bool> = [&crashed, &old, &mine, &old_in_use]
                .map(|name| start(name) == ERROR_ALREADY_EXISTS)
                .to_vec();
            for name in [&crashed, &old, &mine, &old_in_use] {
                stop(&wide(name));
            }
            assert_eq!(left, [false, false, true, true]);
        }
    }
}
