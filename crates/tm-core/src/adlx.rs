//! What AMD's graphics driver tells beyond what Windows passes on: the
//! hotspot temperature, clocks and power draw, through ADLX (AMD Device
//! Library eXtra, <https://gpuopen.com/adlx/>). The library comes with the
//! driver (`amdadlx64.dll` in the system folder); nothing is shipped or
//! installed, and no administrator rights are needed. Without an AMD driver
//! there is simply nothing to read.
//!
//! ADLX objects are C++-style interfaces: a pointer to a table of
//! functions. Only the handful of functions used here is declared, by
//! their place in those tables (ADLX 1.2; interfaces never change once
//! published, newer ones get a new name).

use std::ffi::{c_char, c_void, CStr};
use std::ptr::NonNull;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

/// One card's values, by its name; `None` where the driver says the card
/// doesn't support a value.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub name: String,
    pub celsius: Option<f64>,
    pub hotspot_celsius: Option<f64>,
    pub clock_mhz: Option<i32>,
    pub memory_clock_mhz: Option<i32>,
    /// The GPU chip's power, in watts; `None` for graphics built into a
    /// processor, where it is the whole processor's.
    pub chip_watts: Option<f64>,
    /// The whole card's power, in watts.
    pub board_watts: Option<f64>,
    pub fan_rpm: Option<i32>,
}

/// The values of every AMD card. The library is loaded on the first call
/// and stays loaded: it can be set up only once per process, while several
/// readers may exist.
pub fn read() -> Vec<Reading> {
    static ADLX: OnceLock<Option<Mutex<Adlx>>> = OnceLock::new();
    let Some(adlx) = ADLX.get_or_init(|| Adlx::load().map(Mutex::new)) else {
        return Vec::new();
    };
    match adlx.lock() {
        Ok(mut a) => a.read(),
        Err(_) => Vec::new(),
    }
}

/// A pointer to an ADLX object, never null: what the library hands out is
/// an `Option` of it (the same bits, with null as `None`).
type Object = NonNull<c_void>;
/// `ADLX_RESULT`; 0 is OK, 1 and 2 "already enabled/initialized".
type Status = i32;

fn ok(status: Status) -> bool {
    (0..=2).contains(&status)
}

/// ADLX 1.2.0.72, the version the function tables below are from: major,
/// minor, release and build in 16 bits each.
const VERSION: u64 = (1 << 48) | (2 << 32) | 72;

// Places in the function tables. All but the system object start with
// Acquire (0), Release (1) and QueryInterface (2).
const RELEASE: usize = 1;
const SYSTEM_GET_GPUS: usize = 1;
const SYSTEM_GET_PERFORMANCE_MONITORING: usize = 9;
const LIST_SIZE: usize = 3;
const LIST_AT_GPU: usize = 11;
const GPU_TYPE: usize = 5;
const GPU_NAME: usize = 7;
const MONITORING_CURRENT_GPU_METRICS: usize = 18;
const MONITORING_SUPPORTED_GPU_METRICS: usize = 21;

/// `GPUTYPE_INTEGRATED` of `ADLX_GPU_TYPE`.
const TYPE_INTEGRATED: i32 = 1;

/// The metrics used, by their place in the metrics' table
/// (`IADLXGPUMetrics`); the question whether a card supports one is one
/// place earlier in `IADLXGPUMetricsSupport`.
#[derive(Clone, Copy)]
enum Metric {
    Clock = 5,
    MemoryClock = 6,
    Temperature = 7,
    Hotspot = 8,
    ChipPower = 9,
    BoardPower = 10,
    Fan = 11,
}

/// The function at `place` of `object`'s table.
///
/// # Safety
/// `object` must be a live ADLX object whose table has a function of type
/// `F` (a function pointer) at `place`.
unsafe fn function<F: Copy>(object: Object, place: usize) -> F {
    const { assert!(std::mem::size_of::<F>() == std::mem::size_of::<*const c_void>()) };
    // SAFETY: an ADLX object starts with the pointer to its table (caller).
    unsafe {
        let table = *object.cast::<*const *const c_void>().as_ptr();
        std::mem::transmute_copy(&*table.add(place))
    }
}

/// An ADLX object that is released when dropped.
struct Owned(Object);

impl Owned {
    /// Calls the function at `place` of `parent`, which hands out an object.
    ///
    /// # Safety
    /// `parent` must be live, with a function `(this, *mut object)` there.
    unsafe fn get(parent: Object, place: usize) -> Option<Self> {
        let mut out: Option<Object> = None;
        // SAFETY: as the caller promises; `out` outlives the call.
        let status = unsafe {
            function::<unsafe extern "system" fn(Object, *mut Option<Object>) -> Status>(
                parent, place,
            )(parent, &mut out)
        };
        out.filter(|_| ok(status)).map(Self)
    }

    /// As [`Owned::get`], for a function that also takes a graphics card.
    ///
    /// # Safety
    /// Both must be live, with a function `(this, gpu, *mut object)` there.
    unsafe fn get_for(parent: Object, place: usize, gpu: Object) -> Option<Self> {
        let mut out: Option<Object> = None;
        // SAFETY: as the caller promises; `out` outlives the call.
        let status = unsafe {
            function::<unsafe extern "system" fn(Object, Object, *mut Option<Object>) -> Status>(
                parent, place,
            )(parent, gpu, &mut out)
        };
        out.filter(|_| ok(status)).map(Self)
    }

    /// Reads a plain value; `None` when the driver refuses.
    ///
    /// # Safety
    /// The function at `place` must be `(this, *mut T)`.
    unsafe fn value<T: Default>(&self, place: usize) -> Option<T> {
        let mut out = T::default();
        // SAFETY: as the caller promises; the object is live.
        let status = unsafe {
            function::<unsafe extern "system" fn(Object, *mut T) -> Status>(self.0, place)(
                self.0, &mut out,
            )
        };
        ok(status).then_some(out)
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: a live object with the common three functions first; it
        // is not used after this.
        unsafe {
            function::<unsafe extern "system" fn(Object) -> i32>(self.0, RELEASE)(self.0);
        }
    }
}

struct Card {
    gpu: Owned,
    support: Owned,
    name: String,
    /// Built into the processor.
    integrated: bool,
}

struct Adlx {
    /// Owned by the library, never released.
    system: Object,
    monitoring: Owned,
    cards: Vec<Card>,
    /// When the cards were last listed; they are listed again when one
    /// stops answering (the driver was restarted or updated).
    listed: Instant,
}

// SAFETY: ADLX may be called from any thread; calls are serialised by the
// mutex around it.
unsafe impl Send for Adlx {}

impl Adlx {
    fn load() -> Option<Self> {
        // The 64-bit library; there is none for ARM.
        if !cfg!(target_arch = "x86_64") {
            return None;
        }
        let name: Vec<u16> = "amdadlx64.dll\0".encode_utf16().collect();
        // Only from the system folder, where the driver puts it: a file of
        // that name elsewhere is never loaded.
        // SAFETY: a NUL-terminated name; no reserved handle.
        let library = unsafe {
            LoadLibraryExW(
                name.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if library.is_null() {
            return None;
        }
        // SAFETY: a loaded library and a NUL-terminated name.
        let initialize = unsafe { GetProcAddress(library, c"ADLXInitialize".as_ptr().cast()) }?;
        // SAFETY: the documented signature of ADLXInitialize.
        let initialize: unsafe extern "system" fn(u64, *mut Option<Object>) -> Status =
            unsafe { std::mem::transmute(initialize) };
        let mut system: Option<Object> = None;
        // SAFETY: valid out pointer.
        let status = unsafe { initialize(VERSION, &mut system) };
        let system = system.filter(|_| ok(status))?;
        // SAFETY: the system object lives until ADLXTerminate, which is
        // never called; the places are those of IADLXSystem.
        let monitoring = unsafe { Owned::get(system, SYSTEM_GET_PERFORMANCE_MONITORING) }?;
        let mut adlx = Self {
            system,
            monitoring,
            cards: Vec::new(),
            listed: Instant::now(),
        };
        adlx.list();
        Some(adlx)
    }

    fn list(&mut self) {
        self.listed = Instant::now();
        self.cards.clear();
        // SAFETY: the places and signatures are those of IADLXSystem,
        // IADLXGPUList, IADLXGPU and IADLXPerformanceMonitoringServices.
        unsafe {
            let Some(list) = Owned::get(self.system, SYSTEM_GET_GPUS) else {
                return;
            };
            let size =
                function::<unsafe extern "system" fn(Object) -> u32>(list.0, LIST_SIZE)(list.0);
            let at = function::<
                unsafe extern "system" fn(Object, u32, *mut Option<Object>) -> Status,
            >(list.0, LIST_AT_GPU);
            for i in 0..size.min(16) {
                let mut gpu: Option<Object> = None;
                let status = at(list.0, i, &mut gpu);
                let Some(gpu) = gpu.filter(|_| ok(status)).map(Owned) else {
                    continue;
                };
                let mut name: *const c_char = std::ptr::null();
                let status = function::<
                    unsafe extern "system" fn(Object, *mut *const c_char) -> Status,
                >(gpu.0, GPU_NAME)(gpu.0, &mut name);
                if !ok(status) || name.is_null() {
                    continue;
                }
                let name = CStr::from_ptr(name).to_string_lossy().trim().to_owned();
                let Some(support) =
                    Owned::get_for(self.monitoring.0, MONITORING_SUPPORTED_GPU_METRICS, gpu.0)
                else {
                    continue;
                };
                let integrated = gpu.value::<i32>(GPU_TYPE) == Some(TYPE_INTEGRATED);
                self.cards.push(Card {
                    gpu,
                    support,
                    name,
                    integrated,
                });
            }
        }
    }

    fn read(&mut self) -> Vec<Reading> {
        let mut readings = Vec::new();
        for card in &self.cards {
            // SAFETY: live objects of the expected interfaces; clocks and
            // the fan are `int`, temperatures and power `double`.
            unsafe {
                let Some(metrics) = Owned::get_for(
                    self.monitoring.0,
                    MONITORING_CURRENT_GPU_METRICS,
                    card.gpu.0,
                ) else {
                    continue;
                };
                // `adlx_bool` is a C++ bool, one byte.
                let supported =
                    |m: Metric| card.support.value::<u8>(m as usize - 1).unwrap_or(0) != 0;
                let int = |m: Metric| {
                    supported(m)
                        .then(|| metrics.value::<i32>(m as usize))
                        .flatten()
                };
                let double = |m: Metric| {
                    supported(m)
                        .then(|| metrics.value::<f64>(m as usize))
                        .flatten()
                };
                readings.push(Reading {
                    name: card.name.clone(),
                    celsius: double(Metric::Temperature),
                    hotspot_celsius: double(Metric::Hotspot),
                    clock_mhz: int(Metric::Clock),
                    memory_clock_mhz: int(Metric::MemoryClock),
                    // Built-in graphics report the whole processor here:
                    // dozens of watts while they do nothing.
                    chip_watts: (!card.integrated)
                        .then(|| double(Metric::ChipPower))
                        .flatten(),
                    board_watts: double(Metric::BoardPower),
                    fan_rpm: int(Metric::Fan),
                });
            }
        }
        if (self.cards.is_empty() || readings.len() < self.cards.len())
            && self.listed.elapsed() > Duration::from_secs(30)
        {
            self.list();
        }
        readings
    }
}
