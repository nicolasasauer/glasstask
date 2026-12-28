//! GPU activity per adapter: how busy each kind of engine is (3D, copy,
//! video …) and how much graphics memory is in use. Answers "is the game
//! limited by the GPU?" and "is the video decoded in hardware?".
//!
//! - Windows: performance counters (`GPU Engine`, `GPU Adapter Memory`), the
//!   same source as the Windows Task Manager; graphics memory per process
//!   from `GPU Process Memory`; adapter names and memory sizes from the
//!   graphics kernel (D3DKMT).
//! - Linux: the DRM client statistics in `/proc/<pid>/fdinfo` (amdgpu, i915,
//!   xe), which also give GPU usage and memory per process, and VRAM from sysfs
//!   (amdgpu). Drivers without these statistics (e.g. NVIDIA's) are listed
//!   without engine data.
//!
//! Temperatures, clocks, power draw and the fan ([`GpuTelemetry`]) come from
//! the driver: on Windows through the graphics kernel and, for AMD cards,
//! the driver's own library (see `adlx.rs`); on Linux through hwmon.

use std::collections::{BTreeMap, HashMap};

/// What an engine is for. Platforms and drivers name their engines
/// differently ("3D", "gfx", "render", "rcs"); this is the common meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GpuEngineKind {
    /// 3D rendering and general graphics work.
    Graphics,
    Compute,
    /// Copying data (e.g. between system and graphics memory).
    Copy,
    /// Video decoding and encoding on a shared engine.
    Video,
    VideoDecode,
    VideoEncode,
    /// Video post-processing (scaling, colour conversion).
    VideoProcessing,
    Other,
}

impl GpuEngineKind {
    /// From a Windows `engtype` (`3D`, `VideoDecode`, `Compute_0`, …).
    pub fn from_windows(engtype: &str) -> Self {
        let t: String = engtype
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        match t.as_str() {
            "3d" | "graphics" => Self::Graphics,
            "copy" => Self::Copy,
            "videodecode" => Self::VideoDecode,
            "videoencode" => Self::VideoEncode,
            "videoprocessing" => Self::VideoProcessing,
            _ if t.starts_with("compute") || t.starts_with("cuda") => Self::Compute,
            _ => Self::Other,
        }
    }

    /// From a Linux DRM engine name (`gfx`, `render`, `rcs`, `dec`, …).
    pub fn from_drm(name: &str) -> Self {
        match name {
            "gfx" | "render" | "rcs" => Self::Graphics,
            "compute" | "ccs" => Self::Compute,
            "dma" | "sdma" | "copy" | "bcs" => Self::Copy,
            "video" | "vcs" | "vcn" | "vcn_unified" => Self::Video,
            "dec" | "jpeg" | "vcn_dec" => Self::VideoDecode,
            "video-enhance" | "vecs" => Self::VideoProcessing,
            _ if name.starts_with("enc") || name == "vcn_enc" => Self::VideoEncode,
            _ => Self::Other,
        }
    }
}

/// Utilization of one kind of engine: the busiest engine of that kind,
/// 0–100.
#[derive(Debug, Clone, PartialEq)]
pub struct GpuEngine {
    pub kind: GpuEngineKind,
    pub percent: f32,
}

/// What a graphics card reports about itself at one moment. `None` means
/// the driver doesn't report the value – never shown as 0.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuTelemetry {
    /// The usual GPU temperature (AMD: "edge").
    pub celsius: Option<f32>,
    /// The hottest spot on the chip (AMD: "junction"); decides when the
    /// card slows down.
    pub hotspot_celsius: Option<f32>,
    /// `Some(0)` for a fan that stands still (most cards stop their fans
    /// when idle).
    pub fan_rpm: Option<u32>,
    /// The current clock of the 3D engine and of the graphics memory;
    /// `Some(0)` for a card that sleeps because it has nothing to do.
    pub clock_mhz: Option<u32>,
    pub memory_clock_mhz: Option<u32>,
    /// Power draw of the GPU chip alone, in watts; `None` for graphics
    /// built into a processor, which only know the whole processor's.
    pub chip_watts: Option<f32>,
    /// Power draw of the whole card, in watts.
    pub board_watts: Option<f32>,
}

impl GpuTelemetry {
    /// The power draw to show: the whole card's where known, else the
    /// chip's. A card always reports the same ones, so a line of it
    /// doesn't jump between the two.
    pub fn watts(&self) -> Option<f32> {
        self.board_watts.or(self.chip_watts)
    }

    /// Takes the values missing here from `other`.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn or(self, other: Self) -> Self {
        Self {
            celsius: self.celsius.or(other.celsius),
            hotspot_celsius: self.hotspot_celsius.or(other.hotspot_celsius),
            fan_rpm: self.fan_rpm.or(other.fan_rpm),
            clock_mhz: self.clock_mhz.or(other.clock_mhz),
            memory_clock_mhz: self.memory_clock_mhz.or(other.memory_clock_mhz),
            chip_watts: self.chip_watts.or(other.chip_watts),
            board_watts: self.board_watts.or(other.board_watts),
        }
    }
}

/// A believable temperature; drivers send 0 (or worse) for "unknown".
fn plausible_celsius(c: f64) -> Option<f32> {
    (1.0..=150.0).contains(&c).then_some(c as f32)
}

/// A believable power draw: a running card never draws exactly nothing.
fn plausible_watts(w: f64) -> Option<f32> {
    (w > 0.0 && w < 3000.0).then_some(w as f32)
}

/// A clock in MHz from Hz as Windows' graphics kernel gives it, where 0
/// means "not reported".
#[cfg_attr(not(windows), allow(dead_code))]
fn mhz_of(hz: u64) -> Option<u32> {
    let mhz = hz / 1_000_000;
    (1..=50_000).contains(&mhz).then_some(mhz as u32)
}

/// One graphics adapter, averaged since the previous reading.
#[derive(Debug, Clone, PartialEq)]
pub struct GpuSnapshot {
    /// Stable identifier: the adapter LUID on Windows, the PCI slot on
    /// Linux.
    pub id: String,
    pub name: String,
    /// One entry per kind of engine, in a fixed order. Empty when the
    /// driver doesn't report engine usage.
    pub engines: Vec<GpuEngine>,
    /// Graphics memory on the card ("VRAM"), in bytes.
    pub dedicated_used: Option<u64>,
    pub dedicated_total: Option<u64>,
    /// System memory the GPU uses, in bytes.
    pub shared_used: Option<u64>,
    pub shared_total: Option<u64>,
    /// Temperatures, fan, clocks and power draw.
    pub telemetry: GpuTelemetry,
}

impl GpuSnapshot {
    /// Overall usage as the Windows Task Manager shows it: the busiest
    /// engine. `None` when engines aren't reported.
    pub fn usage(&self) -> Option<f32> {
        self.engines.iter().map(|e| e.percent).reduce(f32::max)
    }
}

/// Everything one [`GpuReader::read`] returns.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuReading {
    pub gpus: Vec<GpuSnapshot>,
    /// GPU usage per process (0–100), where it is not already available
    /// from the process list (Linux).
    pub per_process: HashMap<u32, f32>,
    /// Windows: the cards' temperature and fan for the sensors, so they
    /// aren't asked for twice; `None` elsewhere.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) sensors: Option<Vec<GpuSensors>>,
    /// Graphics memory per process, over all adapters.
    pub memory_per_process: HashMap<u32, GpuMemory>,
    /// Whether a process missing from [`Self::memory_per_process`] uses no
    /// graphics memory (Windows reports every process) rather than being
    /// unknown (Linux: other users' processes, drivers that don't say).
    pub memory_covers_all: bool,
}

/// Graphics memory one process uses, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GpuMemory {
    /// On the graphics card ("VRAM").
    pub dedicated: u64,
    /// Main memory the GPU uses: when the card's own runs out, for data on
    /// its way to the card, and on integrated graphics.
    pub shared: u64,
}

/// Reads [`GpuReading`]s; usage is averaged since the previous reading (or
/// since construction, for the first one).
pub struct GpuReader {
    inner: imp::Reader,
}

impl GpuReader {
    pub fn new() -> Self {
        Self {
            inner: imp::Reader::new(),
        }
    }

    pub fn read(&mut self) -> GpuReading {
        self.inner.read()
    }
}

impl Default for GpuReader {
    fn default() -> Self {
        Self::new()
    }
}

/// One entry per kind, the busiest engine of each, in a fixed order; kinds
/// in `known` are listed (at 0 %) even when no value was seen, so the list
/// doesn't change between readings.
#[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
fn by_kind(
    values: impl IntoIterator<Item = (GpuEngineKind, f64)>,
    known: &std::collections::BTreeSet<GpuEngineKind>,
) -> Vec<GpuEngine> {
    let mut max: BTreeMap<GpuEngineKind, f64> = known.iter().map(|k| (*k, 0.0)).collect();
    for (kind, v) in values {
        let e = max.entry(kind).or_insert(0.0);
        *e = e.max(v);
    }
    max.into_iter()
        .map(|(kind, v)| GpuEngine {
            kind,
            percent: v.clamp(0.0, 100.0) as f32,
        })
        .collect()
}

/// Parts of a Windows `GPU Engine` instance name such as
/// `pid_1234_luid_0x00000000_0x0000C3B7_phys_0_eng_3_engtype_VideoDecode`:
/// (adapter LUID, engine id, engine type).
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_engine_instance(name: &str) -> Option<(String, String, String)> {
    let rest = &name[name.find("luid_")? + 5..];
    let phys = rest.find("_phys_")?;
    let luid = rest[..phys].to_ascii_lowercase();
    let rest = &rest[phys + 1..];
    let engtype = rest.find("_engtype_")?;
    Some((
        luid,
        rest[..engtype].to_owned(),
        rest[engtype + 9..].to_owned(),
    ))
}

/// The process of a Windows `GPU Engine` instance (`pid_1234_luid_…`).
#[cfg_attr(not(windows), allow(dead_code))]
fn engine_pid(name: &str) -> Option<u32> {
    name.strip_prefix("pid_")?.split('_').next()?.parse().ok()
}

/// The adapter LUID of a Windows `GPU Adapter Memory` instance such as
/// `luid_0x00000000_0x0000C3B7_phys_0`.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_adapter_instance(name: &str) -> Option<String> {
    let rest = &name[name.find("luid_")? + 5..];
    let end = rest.find("_phys").unwrap_or(rest.len());
    Some(rest[..end].to_ascii_lowercase())
}

/// Graphics memory per process from the Windows `GPU Process Memory`
/// counters (instances such as `pid_1234_luid_0x00000000_0x0000C3B7_phys_0`),
/// added up over the adapters in `used`, which maps an adapter's LUID to the
/// dedicated memory in use on it. Other adapters (software renderers) are
/// left out: their "graphics memory" is ordinary memory.
///
/// Windows is known to let the dedicated figure of a process grow each time
/// the program frees and takes its memory again (Microsoft KB 4490156), while
/// the adapter's own figure stays right. No process can use more than is in
/// use on the card, so that is the upper limit here.
#[cfg_attr(not(windows), allow(dead_code))]
fn process_memory(
    dedicated: &[(String, f64)],
    shared: &[(String, f64)],
    used: &HashMap<String, Option<u64>>,
) -> HashMap<u32, GpuMemory> {
    // Per process and adapter first (an adapter can have several parts).
    let mut by_adapter: HashMap<(u32, String), GpuMemory> = HashMap::new();
    let mut add = |values: &[(String, f64)], field: fn(&mut GpuMemory) -> &mut u64| {
        for (instance, v) in values {
            let (Some(pid), Some(luid)) = (engine_pid(instance), parse_adapter_instance(instance))
            else {
                continue;
            };
            if used.contains_key(&luid) {
                *field(by_adapter.entry((pid, luid)).or_default()) += v.max(0.0) as u64;
            }
        }
    };
    add(dedicated, |m| &mut m.dedicated);
    add(shared, |m| &mut m.shared);
    let mut out: HashMap<u32, GpuMemory> = HashMap::new();
    for ((pid, luid), m) in by_adapter {
        let limit = used.get(&luid).copied().flatten().unwrap_or(u64::MAX);
        let total = out.entry(pid).or_default();
        total.dedicated += m.dedicated.min(limit);
        total.shared += m.shared;
    }
    out
}

/// Per-engine counters of one DRM client, from its fdinfo.
#[derive(Debug, Clone, Default, PartialEq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct DrmClient {
    pdev: String,
    id: u64,
    /// Busy time per engine, in nanoseconds.
    busy_ns: HashMap<String, u64>,
    /// Number of engines of each class (busy time adds up over them).
    capacity: HashMap<String, u32>,
    /// (busy cycles, total cycles) per engine class (xe driver).
    cycles: HashMap<String, (u64, u64)>,
    /// Memory the client's buffers occupy; `None` if the driver doesn't say.
    memory: Option<GpuMemory>,
}

/// Bytes of a DRM memory value such as `1234 KiB` (bytes without a unit).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn drm_bytes(value: &str) -> Option<u64> {
    let mut parts = value.split_whitespace();
    let n: u64 = parts.next()?.parse().ok()?;
    n.checked_mul(match parts.next() {
        None => 1,
        Some("KiB") => 1 << 10,
        Some("MiB") => 1 << 20,
        Some(_) => return None,
    })
}

/// Adds up a DRM client's memory regions: `vram…` and `local…` are on the
/// card, `gtt` and `system…` are main memory the GPU can reach. Others
/// (amdgpu's `cpu`: moved out of the GPU's reach) don't count.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn drm_memory(regions: &HashMap<String, u64>) -> Option<GpuMemory> {
    let mut sum: Option<GpuMemory> = None;
    for (region, bytes) in regions {
        let name = region.strip_prefix("stolen-").unwrap_or(region);
        if name.starts_with("vram") || name.starts_with("local") {
            sum.get_or_insert_default().dedicated += bytes;
        } else if name.starts_with("gtt") || name.starts_with("system") {
            sum.get_or_insert_default().shared += bytes;
        }
    }
    sum
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_fdinfo(text: &str) -> Option<DrmClient> {
    let mut c = DrmClient::default();
    let mut id = None;
    let mut total_cycles: HashMap<String, u64> = HashMap::new();
    let mut resident: HashMap<String, u64> = HashMap::new();
    // Older amdgpu drivers call the same figure `drm-memory-…`; newer ones
    // write both.
    let mut resident_old: HashMap<String, u64> = HashMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let number = || value.split_whitespace().next()?.parse::<u64>().ok();
        if key == "drm-pdev" {
            c.pdev = value.to_owned();
        } else if key == "drm-client-id" {
            id = number();
        } else if let Some(engine) = key.strip_prefix("drm-engine-capacity-") {
            if let Some(n) = number() {
                c.capacity.insert(engine.to_owned(), n.max(1) as u32);
            }
        } else if let Some(engine) = key.strip_prefix("drm-engine-") {
            if let Some(n) = number() {
                c.busy_ns.insert(engine.to_owned(), n);
            }
        } else if let Some(engine) = key.strip_prefix("drm-total-cycles-") {
            if let Some(n) = number() {
                total_cycles.insert(engine.to_owned(), n);
            }
        } else if let Some(region) = key.strip_prefix("drm-resident-") {
            if let Some(n) = drm_bytes(value) {
                resident.insert(region.to_owned(), n);
            }
        } else if let Some(region) = key.strip_prefix("drm-memory-") {
            if let Some(n) = drm_bytes(value) {
                resident_old.insert(region.to_owned(), n);
            }
        } else if let Some(engine) = key.strip_prefix("drm-cycles-") {
            if let Some(n) = number() {
                c.cycles.insert(engine.to_owned(), (n, 0));
            }
        }
    }
    for (engine, total) in total_cycles {
        if let Some(e) = c.cycles.get_mut(&engine) {
            e.1 = total;
        }
    }
    c.memory = drm_memory(&resident).or_else(|| drm_memory(&resident_old));
    c.id = id?;
    (!c.pdev.is_empty()).then_some(c)
}

/// Share of time each engine of `now` was busy since `before`, 0–1.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn client_usage(before: &DrmClient, now: &DrmClient, secs: f64) -> Vec<(String, f64)> {
    let mut usage = Vec::new();
    if secs > 0.0 {
        for (engine, ns) in &now.busy_ns {
            let Some(old) = before.busy_ns.get(engine) else {
                continue;
            };
            let capacity = f64::from(*now.capacity.get(engine).unwrap_or(&1));
            let share = ns.saturating_sub(*old) as f64 / (secs * 1e9 * capacity);
            usage.push((engine.clone(), share));
        }
    }
    for (engine, (busy, total)) in &now.cycles {
        let Some((old_busy, old_total)) = before.cycles.get(engine) else {
            continue;
        };
        let total = total.saturating_sub(*old_total);
        if total > 0 {
            usage.push((
                engine.clone(),
                busy.saturating_sub(*old_busy) as f64 / total as f64,
            ));
        }
    }
    usage
}

/// What the graphics driver reports about one card's temperature and fan
/// (Windows: the adapter performance data), in its own units.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RawGpuPerf {
    /// Tenths of a degree Celsius; 0 where the driver doesn't say.
    pub deci_celsius: u32,
    pub fan_rpm: u32,
    /// 0 where the card has no fan the driver reports.
    pub max_fan_rpm: u32,
    /// The limits from the capabilities. Drivers report these in whole
    /// degrees (a card gave 110 next to a reading of 370 for 37.0 °C),
    /// though the documentation says tenths; see [`limit_celsius`].
    pub max_limit: u32,
    pub warning_limit: u32,
}

/// One graphics card's sensors, ready for the sensors snapshot.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GpuSensors {
    pub name: String,
    pub celsius: Option<f32>,
    pub high_celsius: Option<f32>,
    pub critical_celsius: Option<f32>,
    /// `None` where the card reports no fan; `Some(0)` for a fan that
    /// stands still (most cards stop their fans when idle).
    pub fan_rpm: Option<u32>,
}

/// Turns the driver's numbers into readings: an implausible temperature
/// (0 means "not reported") is dropped, a fan counts where the card names
/// a top speed or turns. `None` when nothing is left.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn gpu_sensors_of(name: &str, raw: RawGpuPerf) -> Option<GpuSensors> {
    let deg = |v: u32| {
        (v > 0)
            .then_some(v as f32 / 10.0)
            .filter(|c| (1.0..=150.0).contains(c))
    };
    let celsius = deg(raw.deci_celsius);
    let limit = |v: u32| limit_celsius(v).filter(|l| celsius.is_none_or(|c| *l > c));
    let fan_rpm = (raw.max_fan_rpm > 0 || raw.fan_rpm > 0).then_some(raw.fan_rpm);
    (celsius.is_some() || fan_rpm.is_some()).then(|| GpuSensors {
        name: name.to_owned(),
        celsius,
        high_celsius: limit(raw.warning_limit),
        critical_celsius: limit(raw.max_limit),
        fan_rpm,
    })
}

/// A temperature limit from the adapter capabilities in °C: whole degrees
/// as drivers send them, tenths where the value can only be that (above
/// 200). 0 means "not reported". A limit at or below the current reading
/// is dropped by the caller: it would mark a cool card as hot.
#[cfg_attr(not(windows), allow(dead_code))]
fn limit_celsius(v: u32) -> Option<f32> {
    let c = if v > 200 { v as f32 / 10.0 } else { v as f32 };
    (v > 0 && (30.0..=150.0).contains(&c)).then_some(c)
}

#[cfg(windows)]
pub(crate) use imp::sensors as gpu_sensors;

/// What the hwmon chip of the graphics card at `device` (its folder in
/// sysfs) reports. The kernel names the values: amdgpu's are `edge` and
/// `junction` (temperatures), `sclk` and `mclk` (clocks) and `PPT` (power);
/// other drivers have an unnamed first temperature.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn hwmon_telemetry(device: &std::path::Path) -> GpuTelemetry {
    let Some(dir) = std::fs::read_dir(device.join("hwmon"))
        .ok()
        .and_then(|mut d| d.next()?.ok())
        .map(|e| e.path())
    else {
        return GpuTelemetry::default();
    };
    let text = |file: String| {
        std::fs::read_to_string(dir.join(file))
            .ok()
            .map(|s| s.trim().to_owned())
    };
    let number = |file: String| text(file)?.parse::<f64>().ok();
    // The input of `kind` (temp, freq) labelled `label`.
    let labelled = |kind: &str, label: &str| {
        (1..=4)
            .find(|n| text(format!("{kind}{n}_label")).as_deref() == Some(label))
            .and_then(|n| number(format!("{kind}{n}_input")))
    };
    let celsius = |milli: f64| plausible_celsius(milli / 1000.0);
    let mhz = |hz: f64| (0.0..5e10).contains(&hz).then_some((hz / 1e6) as u32);
    let celsius_of_edge = labelled("temp", "edge");
    GpuTelemetry {
        celsius: celsius_of_edge
            .or_else(|| {
                text("temp1_label".into())
                    .is_none()
                    .then(|| number("temp1_input".into()))
                    .flatten()
            })
            .and_then(celsius),
        hotspot_celsius: labelled("temp", "junction").and_then(celsius),
        fan_rpm: number("fan1_input".into())
            .filter(|r| (0.0..60_000.0).contains(r))
            .map(|r| r as u32),
        clock_mhz: labelled("freq", "sclk").and_then(mhz),
        memory_clock_mhz: labelled("freq", "mclk").and_then(mhz),
        // Microwatts; averaged by older drivers, the moment's by newer.
        // amdgpu gives built-in graphics no power limit, and what it calls
        // their power is the whole processor's.
        chip_watts: (celsius_of_edge.is_none() || dir.join("power1_cap").exists())
            .then(|| number("power1_average".into()).or_else(|| number("power1_input".into())))
            .flatten()
            .and_then(|uw| plausible_watts(uw / 1e6)),
        board_watts: None,
    }
}

/// The vendor library's values for the adapter `name`. The two list the
/// cards apart, so they are matched by name; with two cards of the same
/// name nothing tells which is which, and neither gets values.
#[cfg_attr(not(windows), allow(dead_code))]
fn only_named<'a, T>(all: &'a [T], name: &str, name_of: impl Fn(&T) -> &str) -> Option<&'a T> {
    let mut same = all
        .iter()
        .filter(|t| name_of(t).trim().eq_ignore_ascii_case(name.trim()));
    let first = same.next()?;
    same.next().is_none().then_some(first)
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{by_kind, client_usage, parse_fdinfo, DrmClient, GpuEngineKind, GpuReading};
    use super::{GpuEngineKind as K, GpuMemory, GpuSnapshot};
    use std::collections::{BTreeSet, HashMap};
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    struct Device {
        slot: String,
        name: String,
        sysfs: PathBuf,
        /// Kinds shown for this device (expected ones plus any seen).
        kinds: BTreeSet<GpuEngineKind>,
        /// Whether the driver reports engine usage at all.
        engines: bool,
    }

    type Clients = HashMap<(String, u64), (u32, DrmClient)>;

    pub struct Reader {
        devices: Vec<Device>,
        previous: Option<(Instant, Clients)>,
    }

    impl Reader {
        pub fn new() -> Self {
            let devices = devices();
            let mut reader = Self {
                devices,
                previous: None,
            };
            if !reader.devices.is_empty() {
                let _ = reader.read(); // baseline
            }
            reader
        }

        pub fn read(&mut self) -> GpuReading {
            if self.devices.is_empty() {
                return GpuReading::default();
            }
            let now = Instant::now();
            let current = if self.devices.iter().any(|d| d.engines) {
                clients()
            } else {
                Clients::new()
            };
            let previous = self.previous.replace((now, current));
            let current = &self.previous.as_ref().expect("just set").1;

            // Share per (device, engine) and per (process, device, engine).
            let mut device_usage: HashMap<(String, String), f64> = HashMap::new();
            let mut process_usage: HashMap<(u32, String, String), f64> = HashMap::new();
            if let Some((then, before)) = &previous {
                let secs = now.duration_since(*then).as_secs_f64();
                for (key, (pid, client)) in current {
                    let Some((_, old)) = before.get(key) else {
                        continue;
                    };
                    for (engine, share) in client_usage(old, client, secs) {
                        *device_usage
                            .entry((client.pdev.clone(), engine.clone()))
                            .or_default() += share;
                        *process_usage
                            .entry((*pid, client.pdev.clone(), engine))
                            .or_default() += share;
                    }
                }
            }

            let mut per_process: HashMap<u32, f32> = HashMap::new();
            for ((pid, _, _), share) in process_usage {
                let p = per_process.entry(pid).or_default();
                *p = p.max((share * 100.0).clamp(0.0, 100.0) as f32);
            }

            let mut memory_per_process: HashMap<u32, GpuMemory> = HashMap::new();
            for (pid, client) in current.values() {
                if let Some(m) = client.memory {
                    let sum = memory_per_process.entry(*pid).or_default();
                    sum.dedicated += m.dedicated;
                    sum.shared += m.shared;
                }
            }

            let gpus = self
                .devices
                .iter_mut()
                .map(|d| {
                    let values: Vec<(K, f64)> = device_usage
                        .iter()
                        .filter(|((slot, _), _)| *slot == d.slot)
                        .map(|((_, engine), share)| (K::from_drm(engine), share * 100.0))
                        .collect();
                    d.kinds.extend(values.iter().map(|(k, _)| *k));
                    let read = |file: &str| -> Option<u64> {
                        std::fs::read_to_string(d.sysfs.join(file))
                            .ok()?
                            .trim()
                            .parse()
                            .ok()
                    };
                    GpuSnapshot {
                        id: d.slot.clone(),
                        name: d.name.clone(),
                        engines: if d.engines {
                            by_kind(values, &d.kinds)
                        } else {
                            Vec::new()
                        },
                        dedicated_used: read("mem_info_vram_used"),
                        dedicated_total: read("mem_info_vram_total"),
                        shared_used: read("mem_info_gtt_used"),
                        shared_total: read("mem_info_gtt_total"),
                        telemetry: super::hwmon_telemetry(&d.sysfs),
                    }
                })
                .collect();
            GpuReading {
                gpus,
                per_process,
                sensors: None,
                memory_per_process,
                memory_covers_all: false,
            }
        }
    }

    /// Graphics adapters with a driver we know. Virtual adapters of
    /// virtual machines have no engines to show and are left out.
    fn devices() -> Vec<Device> {
        let Ok(dir) = std::fs::read_dir("/sys/class/drm") else {
            return Vec::new();
        };
        let mut devices: Vec<Device> = dir
            .flatten()
            .filter_map(|e| {
                let card = e.file_name().to_string_lossy().into_owned();
                let n = card.strip_prefix("card")?;
                if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let sysfs = std::fs::canonicalize(e.path().join("device")).ok()?;
                let slot = sysfs.file_name()?.to_string_lossy().into_owned();
                let driver = std::fs::read_link(sysfs.join("driver"))
                    .ok()?
                    .file_name()?
                    .to_string_lossy()
                    .into_owned();
                let kinds: BTreeSet<K> = match driver.as_str() {
                    "amdgpu" => [
                        K::Graphics,
                        K::Compute,
                        K::Copy,
                        K::VideoDecode,
                        K::VideoEncode,
                    ]
                    .into(),
                    "i915" | "xe" => [K::Graphics, K::Copy, K::Video, K::VideoProcessing].into(),
                    "nvidia" | "nouveau" | "radeon" => BTreeSet::new(),
                    _ => return None,
                };
                Some(Device {
                    name: name_of(&sysfs, &driver),
                    engines: !kinds.is_empty(),
                    slot,
                    sysfs,
                    kinds,
                })
            })
            .collect();
        devices.sort_by(|a, b| a.slot.cmp(&b.slot));
        devices.dedup_by(|a, b| a.slot == b.slot);
        devices
    }

    fn name_of(sysfs: &Path, driver: &str) -> String {
        let read = |file: &str| {
            std::fs::read_to_string(sysfs.join(file))
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        if let Some(product) = read("product_name") {
            return product;
        }
        let vendor = match read("vendor").as_deref() {
            Some("0x1002") => "AMD",
            Some("0x10de") => "NVIDIA",
            Some("0x8086") => "Intel",
            _ => return driver.to_owned(),
        };
        format!("{vendor} GPU ({driver})")
    }

    /// All DRM clients of all processes we may look at, by (PCI slot,
    /// client id). A client shared by several processes counts once.
    fn clients() -> Clients {
        let mut clients = Clients::new();
        let Ok(proc_dir) = std::fs::read_dir("/proc") else {
            return clients;
        };
        for entry in proc_dir.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) else {
                continue;
            };
            for fd in fds.flatten() {
                let is_dri = std::fs::read_link(fd.path())
                    .is_ok_and(|target| target.starts_with("/dev/dri/"));
                if !is_dri {
                    continue;
                }
                let info = entry.path().join("fdinfo").join(fd.file_name());
                let Some(client) = std::fs::read_to_string(info)
                    .ok()
                    .and_then(|text| parse_fdinfo(&text))
                else {
                    continue;
                };
                clients
                    .entry((client.pdev.clone(), client.id))
                    .or_insert((pid, client));
            }
        }
        clients
    }
}

#[cfg(windows)]
mod imp {
    use super::{
        by_kind, engine_pid, parse_adapter_instance, parse_engine_instance, process_memory,
        GpuEngineKind,
    };
    use super::{GpuReading, GpuSnapshot, GpuTelemetry};
    use crate::pdh::{Counter, Query};
    use std::collections::{BTreeSet, HashMap};

    struct Adapter {
        luid: String,
        name: String,
        dedicated_total: Option<u64>,
        shared_total: Option<u64>,
        kinds: BTreeSet<GpuEngineKind>,
    }

    pub struct Reader {
        adapters: Vec<Adapter>,
        query: Option<(Query, Counter, Counter, Counter)>,
        /// Dedicated and shared memory per process, in the same query.
        process_memory: Option<(Counter, Counter)>,
    }

    impl Reader {
        pub fn new() -> Self {
            let mut process_memory = None;
            let query = Query::open().and_then(|q| {
                let engines = q.add("\\GPU Engine(*)\\Utilization Percentage")?;
                let dedicated = q.add("\\GPU Adapter Memory(*)\\Dedicated Usage")?;
                let shared = q.add("\\GPU Adapter Memory(*)\\Shared Usage")?;
                // Windows 10 has them since version 1709.
                process_memory = q
                    .add("\\GPU Process Memory(*)\\Dedicated Usage")
                    .zip(q.add("\\GPU Process Memory(*)\\Shared Usage"));
                q.collect(); // baseline
                Some((q, engines, dedicated, shared))
            });
            Self {
                adapters: adapters(),
                query,
                process_memory,
            }
        }

        pub fn read(&mut self) -> GpuReading {
            let perf = adapter_perf();
            let sensors = Some(sensors_of(&perf));
            let Some((q, engines, dedicated, shared)) = &self.query else {
                return GpuReading {
                    sensors,
                    ..GpuReading::default()
                };
            };
            if !q.collect() {
                return GpuReading {
                    sensors,
                    ..GpuReading::default()
                };
            }
            let vendor = crate::adlx::read();
            // Each engine's usage is reported per process: add them up.
            let mut per_engine: HashMap<(String, String), (GpuEngineKind, f64)> = HashMap::new();
            // Per process and engine: a process's usage is its busiest
            // engine (3D, compute, copy, video …), as the Windows Task
            // Manager shows it – compute-only work such as an AI model
            // counts too.
            let mut process_engine: HashMap<(u32, String, String), f64> = HashMap::new();
            for (instance, v) in q.array(*engines) {
                if let Some((luid, engine, engtype)) = parse_engine_instance(&instance) {
                    if let Some(pid) = engine_pid(&instance) {
                        *process_engine
                            .entry((pid, luid.clone(), engine.clone()))
                            .or_default() += v;
                    }
                    let e = per_engine
                        .entry((luid, engine))
                        .or_insert((GpuEngineKind::from_windows(&engtype), 0.0));
                    e.1 += v;
                }
            }
            let mut per_process: HashMap<u32, f32> = HashMap::new();
            for ((pid, _, _), v) in process_engine {
                let p = per_process.entry(pid).or_default();
                *p = p.max(v.clamp(0.0, 100.0) as f32);
            }
            let memory = |counter: Counter| -> HashMap<String, u64> {
                let mut by_luid = HashMap::new();
                for (instance, v) in q.array(counter) {
                    if let Some(luid) = parse_adapter_instance(&instance) {
                        *by_luid.entry(luid).or_insert(0) += v.max(0.0) as u64;
                    }
                }
                by_luid
            };
            let dedicated = memory(*dedicated);
            let shared = memory(*shared);

            let used: HashMap<String, Option<u64>> = self
                .adapters
                .iter()
                .map(|a| (a.luid.clone(), dedicated.get(&a.luid).copied()))
                .collect();
            let (per_dedicated, per_shared) = self
                .process_memory
                .map(|(d, s)| (q.array(d), q.array(s)))
                .unwrap_or_default();
            let memory_per_process = process_memory(&per_dedicated, &per_shared, &used);
            // Without a single process on a hardware adapter, the counters
            // say nothing: unknown, not 0.
            let memory_covers_all = !memory_per_process.is_empty();

            // Counters of adapters the kernel doesn't list as hardware
            // (software renderers, remote display adapters) are left out:
            // they have no name or memory to show. Their processes still
            // count above.

            let gpus = self
                .adapters
                .iter_mut()
                .map(|a| {
                    let values: Vec<(GpuEngineKind, f64)> = per_engine
                        .iter()
                        .filter(|((luid, _), _)| *luid == a.luid)
                        .map(|(_, v)| *v)
                        .collect();
                    a.kinds.extend(values.iter().map(|(k, _)| *k));
                    GpuSnapshot {
                        id: a.luid.clone(),
                        name: a.name.clone(),
                        engines: by_kind(values, &a.kinds),
                        dedicated_used: dedicated.get(&a.luid).copied(),
                        dedicated_total: a.dedicated_total,
                        shared_used: shared.get(&a.luid).copied(),
                        shared_total: a.shared_total,
                        telemetry: telemetry(&a.luid, &a.name, &perf, &vendor),
                    }
                })
                .collect();
            GpuReading {
                gpus,
                per_process,
                sensors,
                memory_per_process,
                memory_covers_all,
            }
        }
    }

    use windows_sys::Wdk::Graphics::Direct3D::{
        D3DKMTCloseAdapter, D3DKMTEnumAdapters2, D3DKMTQueryAdapterInfo, D3DKMT_ADAPTERINFO,
        D3DKMT_ADAPTERREGISTRYINFO, D3DKMT_ADAPTER_PERFDATA, D3DKMT_ADAPTER_PERFDATACAPS,
        D3DKMT_CLOSEADAPTER, D3DKMT_ENUMADAPTERS2, D3DKMT_NODE_PERFDATA, D3DKMT_QUERYADAPTERINFO,
        D3DKMT_SEGMENTSIZEINFO, KMTQAITYPE_ADAPTERPERFDATA, KMTQAITYPE_ADAPTERPERFDATA_CAPS,
        KMTQAITYPE_ADAPTERREGISTRYINFO, KMTQAITYPE_GETSEGMENTSIZE, KMTQAITYPE_NODEPERFDATA,
        KMTQUERYADAPTERINFOTYPE,
    };

    /// One hardware adapter, open while [`for_each_adapter`] runs its
    /// closure on it.
    struct OpenAdapter {
        handle: u32,
        luid: String,
        name: String,
    }

    impl OpenAdapter {
        /// Asks the kernel about this adapter; a zeroed `T` goes in, so
        /// index fields (e.g. the physical adapter) ask for the first.
        ///
        /// # Safety
        /// `T` must be the struct the kernel expects for `kind`.
        unsafe fn query<T>(&self, kind: KMTQUERYADAPTERINFOTYPE) -> Option<T> {
            // SAFETY: plain C struct, zeroed is valid.
            let mut out: T = unsafe { std::mem::zeroed() };
            let mut q = D3DKMT_QUERYADAPTERINFO {
                hAdapter: self.handle,
                Type: kind,
                pPrivateDriverData: (&mut out as *mut T).cast(),
                PrivateDriverDataSize: std::mem::size_of::<T>() as u32,
            };
            // SAFETY: `out` matches `kind` (caller) and outlives the call.
            (unsafe { D3DKMTQueryAdapterInfo(&mut q) } >= 0).then_some(out)
        }
    }

    /// Opens each hardware graphics adapter once (the software renderer
    /// and duplicates left out) and runs `f` on it.
    fn for_each_adapter(mut f: impl FnMut(&OpenAdapter)) {
        let mut e = D3DKMT_ENUMADAPTERS2 {
            NumAdapters: 0,
            pAdapters: std::ptr::null_mut(),
        };
        // SAFETY: a null array asks for the number of adapters.
        if unsafe { D3DKMTEnumAdapters2(&mut e) } < 0 || e.NumAdapters == 0 {
            return;
        }
        // SAFETY: zeroed is a valid bit pattern for this plain C struct.
        let mut infos: Vec<D3DKMT_ADAPTERINFO> =
            vec![unsafe { std::mem::zeroed() }; e.NumAdapters as usize];
        e.pAdapters = infos.as_mut_ptr();
        // SAFETY: the array holds `NumAdapters` elements.
        if unsafe { D3DKMTEnumAdapters2(&mut e) } < 0 {
            return;
        }
        infos.truncate(e.NumAdapters as usize);

        let mut seen: Vec<String> = Vec::new();
        for (i, info) in infos.iter().enumerate() {
            let mut adapter = OpenAdapter {
                handle: info.hAdapter,
                luid: format!(
                    "0x{:08x}_0x{:08x}",
                    info.AdapterLuid.HighPart as u32, info.AdapterLuid.LowPart
                ),
                name: String::new(),
            };
            // SAFETY: the type matches its query kind.
            let registry: Option<D3DKMT_ADAPTERREGISTRYINFO> =
                unsafe { adapter.query(KMTQAITYPE_ADAPTERREGISTRYINFO) };
            adapter.name = registry
                .map(|r| wide(&r.AdapterString))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("GPU {i}"));
            // The software renderer is no hardware; the Task Manager hides it too.
            if !adapter.name.starts_with("Microsoft Basic") && !seen.contains(&adapter.luid) {
                seen.push(adapter.luid.clone());
                f(&adapter);
            }
            // SAFETY: the handle came from D3DKMTEnumAdapters2.
            unsafe {
                D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
                    hAdapter: info.hAdapter,
                })
            };
        }
    }

    /// Hardware graphics adapters with name and memory sizes.
    fn adapters() -> Vec<Adapter> {
        let mut adapters: Vec<Adapter> = Vec::new();
        for_each_adapter(|a| {
            // SAFETY: the type matches its query kind.
            let sizes: Option<D3DKMT_SEGMENTSIZEINFO> =
                unsafe { a.query(KMTQAITYPE_GETSEGMENTSIZE) };
            adapters.push(Adapter {
                luid: a.luid.clone(),
                name: a.name.clone(),
                dedicated_total: sizes.map(|s| s.DedicatedVideoMemorySize).filter(|s| *s > 0),
                shared_total: sizes.map(|s| s.SharedSystemMemorySize).filter(|s| *s > 0),
                kinds: BTreeSet::new(),
            });
        });
        adapters
    }

    /// What the driver reports about one adapter to Windows.
    struct Perf {
        luid: String,
        name: String,
        raw: super::RawGpuPerf,
        clock_mhz: Option<u32>,
        memory_clock_mhz: Option<u32>,
    }

    /// The driver's performance data of each adapter, as the Task Manager
    /// reads it: readable by any user, for drivers of WDDM 2.4 and newer.
    fn adapter_perf() -> Vec<Perf> {
        let mut out = Vec::new();
        for_each_adapter(|a| {
            // SAFETY: the types match their query kinds; physical adapter 0
            // (the zeroed index) is the card itself, and node 0 its 3D
            // engine.
            let perf: Option<D3DKMT_ADAPTER_PERFDATA> =
                unsafe { a.query(KMTQAITYPE_ADAPTERPERFDATA) };
            let Some(perf) = perf else { return };
            let caps: Option<D3DKMT_ADAPTER_PERFDATACAPS> =
                unsafe { a.query(KMTQAITYPE_ADAPTERPERFDATA_CAPS) };
            let node: Option<D3DKMT_NODE_PERFDATA> = unsafe { a.query(KMTQAITYPE_NODEPERFDATA) };
            out.push(Perf {
                luid: a.luid.clone(),
                name: a.name.clone(),
                raw: super::RawGpuPerf {
                    deci_celsius: perf.Temperature,
                    fan_rpm: perf.FanRPM,
                    max_fan_rpm: caps.map_or(0, |c| c.MaxFanRPM),
                    max_limit: caps.map_or(0, |c| c.TemperatureMax),
                    warning_limit: caps.map_or(0, |c| c.TemperatureWarning),
                },
                clock_mhz: node.and_then(|n| super::mhz_of(n.Frequency)),
                memory_clock_mhz: super::mhz_of(perf.MemoryFrequency),
            });
        });
        out
    }

    /// Temperature and fan of each graphics card; adapters that report
    /// neither are left out.
    fn sensors_of(perf: &[Perf]) -> Vec<super::GpuSensors> {
        perf.iter()
            .filter_map(|p| super::gpu_sensors_of(&p.name, p.raw))
            .collect()
    }

    pub(crate) fn sensors() -> Vec<super::GpuSensors> {
        sensors_of(&adapter_perf())
    }

    /// One adapter's telemetry: temperature and fan as Windows shows them
    /// everywhere, the rest from the vendor's library first (it says what a
    /// card supports), then from Windows.
    fn telemetry(
        luid: &str,
        name: &str,
        perf: &[Perf],
        vendor: &[crate::adlx::Reading],
    ) -> GpuTelemetry {
        let windows = perf.iter().find(|p| p.luid == luid);
        let sensors = windows.and_then(|p| super::gpu_sensors_of(&p.name, p.raw));
        let vendor = super::only_named(vendor, name, |r| r.name.as_str())
            .map(|r| GpuTelemetry {
                celsius: r.celsius.and_then(super::plausible_celsius),
                hotspot_celsius: r.hotspot_celsius.and_then(super::plausible_celsius),
                fan_rpm: r.fan_rpm.and_then(|v| u32::try_from(v).ok()),
                clock_mhz: r.clock_mhz.and_then(|v| u32::try_from(v).ok()),
                memory_clock_mhz: r.memory_clock_mhz.and_then(|v| u32::try_from(v).ok()),
                chip_watts: r.chip_watts.and_then(super::plausible_watts),
                board_watts: r.board_watts.and_then(super::plausible_watts),
            })
            .unwrap_or_default();
        GpuTelemetry {
            celsius: sensors.as_ref().and_then(|s| s.celsius),
            fan_rpm: sensors.as_ref().and_then(|s| s.fan_rpm),
            ..Default::default()
        }
        .or(vendor)
        .or(GpuTelemetry {
            clock_mhz: windows.and_then(|p| p.clock_mhz),
            memory_clock_mhz: windows.and_then(|p| p.memory_clock_mhz),
            ..Default::default()
        })
    }

    fn wide(s: &[u16]) -> String {
        let end = s.iter().position(|c| *c == 0).unwrap_or(s.len());
        String::from_utf16_lossy(&s[..end]).trim().to_owned()
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    use super::GpuReading;

    pub struct Reader;

    impl Reader {
        pub fn new() -> Self {
            Self
        }

        pub fn read(&mut self) -> GpuReading {
            GpuReading::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn reader_returns_plausible_values() {
        let mut r = GpuReader::new();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let reading = r.read();
        for g in &reading.gpus {
            assert!(!g.name.is_empty());
            assert!(g.engines.iter().all(|e| (0.0..=100.0).contains(&e.percent)));
        }
        assert!(reading
            .per_process
            .values()
            .all(|v| (0.0..=100.0).contains(v)));
    }

    #[test]
    fn maps_engine_names() {
        use GpuEngineKind as K;
        assert_eq!(K::from_windows("3D"), K::Graphics);
        assert_eq!(K::from_windows("VideoDecode"), K::VideoDecode);
        assert_eq!(K::from_windows("Video Encode"), K::VideoEncode);
        assert_eq!(K::from_windows("Compute_1"), K::Compute);
        assert_eq!(K::from_windows("Security"), K::Other);
        assert_eq!(K::from_drm("gfx"), K::Graphics);
        assert_eq!(K::from_drm("render"), K::Graphics);
        assert_eq!(K::from_drm("enc_1"), K::VideoEncode);
        assert_eq!(K::from_drm("video-enhance"), K::VideoProcessing);
        assert_eq!(K::from_drm("bcs"), K::Copy);
    }

    #[test]
    fn groups_by_kind_with_the_busiest_engine() {
        use GpuEngineKind as K;
        let known: BTreeSet<K> = [K::Graphics, K::Copy].into();
        let engines = by_kind(
            [
                (K::VideoDecode, 30.0),
                (K::Graphics, 20.0),
                (K::Graphics, 140.0),
            ],
            &known,
        );
        assert_eq!(
            engines,
            vec![
                GpuEngine {
                    kind: K::Graphics,
                    percent: 100.0
                },
                GpuEngine {
                    kind: K::Copy,
                    percent: 0.0
                },
                GpuEngine {
                    kind: K::VideoDecode,
                    percent: 30.0
                },
            ]
        );
        let gpu = GpuSnapshot {
            id: String::new(),
            name: String::new(),
            engines,
            dedicated_used: None,
            dedicated_total: None,
            shared_used: None,
            shared_total: None,
            telemetry: Default::default(),
        };
        assert_eq!(gpu.usage(), Some(100.0));
    }

    /// Prints what this computer's graphics cards report and what reading
    /// them costs, for checking on real hardware:
    /// `cargo test -p tm-core this_computers_cards -- --ignored --nocapture`
    #[test]
    #[ignore = "prints this computer's readings"]
    fn this_computers_cards() {
        #[cfg(windows)]
        for _ in 0..3 {
            let start = std::time::Instant::now();
            let vendor = crate::adlx::read();
            println!("ADLX in {:?}: {vendor:#?}", start.elapsed());
        }
        #[cfg(windows)]
        for _ in 0..3 {
            let start = std::time::Instant::now();
            let n = gpu_sensors().len();
            println!("Windows' own data of {n} cards in {:?}", start.elapsed());
        }
        let mut reader = GpuReader::new();
        for _ in 0..5 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let start = std::time::Instant::now();
            let gpus = reader.read().gpus;
            println!("read in {:?}:", start.elapsed());
            for g in gpus {
                println!("  {} ({:?} %): {:?}", g.name, g.usage(), g.telemetry);
            }
        }
    }

    /// A graphics card's folder in sysfs with a hwmon chip of `files`.
    fn hwmon_card(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let chip = dir.path().join("hwmon/hwmon3");
        std::fs::create_dir_all(&chip).unwrap();
        for (name, value) in files {
            std::fs::write(chip.join(name), format!("{value}\n")).unwrap();
        }
        dir
    }

    #[test]
    fn reads_temperatures_clocks_and_power_from_hwmon() {
        let card = hwmon_card(&[
            ("temp1_label", "edge"),
            ("temp1_input", "61000"),
            ("temp2_label", "junction"),
            ("temp2_input", "78000"),
            ("temp3_label", "mem"),
            ("temp3_input", "70000"),
            ("fan1_input", "0"),
            ("freq1_label", "sclk"),
            ("freq1_input", "2505000000"),
            ("freq2_label", "mclk"),
            ("freq2_input", "1124000000"),
            ("power1_average", "143000000"),
            ("power1_cap", "165000000"),
        ]);
        assert_eq!(
            hwmon_telemetry(card.path()),
            GpuTelemetry {
                celsius: Some(61.0),
                hotspot_celsius: Some(78.0),
                // Stands still, which is not "not reported".
                fan_rpm: Some(0),
                clock_mhz: Some(2505),
                memory_clock_mhz: Some(1124),
                chip_watts: Some(143.0),
                board_watts: None,
            }
        );
    }

    #[test]
    fn built_in_graphics_dont_pass_the_processors_power_for_theirs() {
        let built_in = hwmon_card(&[
            ("temp1_label", "edge"),
            ("temp1_input", "41000"),
            ("power1_input", "88000000"),
        ]);
        let t = hwmon_telemetry(built_in.path());
        assert_eq!(t.celsius, Some(41.0));
        assert_eq!(t.watts(), None);
    }

    #[test]
    fn missing_telemetry_is_none_not_zero() {
        // A driver that only knows an unnamed temperature.
        let card = hwmon_card(&[("temp1_input", "47000"), ("power1_input", "0")]);
        assert_eq!(
            hwmon_telemetry(card.path()),
            GpuTelemetry {
                celsius: Some(47.0),
                ..Default::default()
            }
        );
        let none = tempfile::tempdir().unwrap();
        assert_eq!(hwmon_telemetry(none.path()), GpuTelemetry::default());
        assert_eq!(plausible_celsius(0.0), None);
        assert_eq!(plausible_watts(0.0), None);
        assert_eq!(mhz_of(0), None);
        assert_eq!(mhz_of(2_505_000_000), Some(2505));
    }

    #[test]
    fn the_first_source_wins_and_the_card_comes_before_the_chip() {
        let first = GpuTelemetry {
            celsius: Some(50.0),
            chip_watts: Some(90.0),
            ..Default::default()
        };
        assert_eq!(first.watts(), Some(90.0));
        let both = first.or(GpuTelemetry {
            celsius: Some(40.0),
            board_watts: Some(120.0),
            ..Default::default()
        });
        assert_eq!(both.celsius, Some(50.0));
        assert_eq!(both.watts(), Some(120.0));
        assert_eq!(GpuTelemetry::default().watts(), None);
    }

    #[test]
    fn matches_vendor_values_by_an_unambiguous_name() {
        let cards = ["AMD Radeon RX 7600", "AMD Radeon(TM) Graphics"];
        let find = |all: &[&'static str], name: &str| only_named(all, name, |c| c).copied();
        assert_eq!(find(&cards, "AMD Radeon RX 7600 "), Some(cards[0]));
        assert_eq!(find(&cards, "Other"), None);
        assert_eq!(find(&[cards[0], cards[0]], cards[0]), None, "twins");
    }

    #[test]
    fn parses_windows_instances() {
        assert_eq!(
            parse_engine_instance(
                "pid_1234_luid_0x00000000_0x0000C3B7_phys_0_eng_3_engtype_VideoDecode"
            ),
            Some((
                "0x00000000_0x0000c3b7".into(),
                "phys_0_eng_3".into(),
                "VideoDecode".into()
            ))
        );
        assert_eq!(
            parse_adapter_instance("luid_0x00000000_0x0000C3B7_phys_0"),
            Some("0x00000000_0x0000c3b7".into())
        );
        assert_eq!(parse_engine_instance("_Total"), None);
        assert_eq!(
            engine_pid("pid_1234_luid_0x00000000_0x0000C3B7_phys_0_eng_3_engtype_3D"),
            Some(1234)
        );
        assert_eq!(engine_pid("_Total"), None);
    }

    #[test]
    fn adds_up_graphics_memory_per_process() {
        const CARD: &str = "luid_0x00000000_0x0000C3B7_phys_0";
        const MB: f64 = 1024.0 * 1024.0;
        let of = |pid: u32, adapter: &str, mb: f64| (format!("pid_{pid}_{adapter}"), mb * MB);
        let other = "luid_0x00000000_0x0000D000_phys_0";
        let software = "luid_0x00000000_0x0000E000_phys_0";
        let used = HashMap::from([
            ("0x00000000_0x0000c3b7".to_owned(), Some(4096 << 20)),
            ("0x00000000_0x0000d000".to_owned(), None),
        ]);
        let memory = process_memory(
            &[
                of(1, CARD, 3000.0),
                of(1, other, 100.0),
                // More than is in use on the card: Windows counts too much.
                of(2, CARD, 9000.0),
                of(3, software, 50.0),
                ("_Total".to_owned(), 1.0),
            ],
            &[of(1, CARD, 200.0), of(4, CARD, 10.0)],
            &used,
        );
        let mb = |dedicated: u64, shared: u64| GpuMemory {
            dedicated: dedicated << 20,
            shared: shared << 20,
        };
        assert_eq!(
            memory,
            HashMap::from([(1, mb(3100, 200)), (2, mb(4096, 0)), (4, mb(0, 10))])
        );
    }

    #[test]
    fn reads_graphics_memory_from_fdinfo() {
        let memory = |lines: &str| {
            parse_fdinfo(&format!(
                "drm-client-id: 3\ndrm-pdev: 0000:03:00.0\n{lines}"
            ))
            .expect("a DRM client")
            .memory
        };
        let kib = |dedicated: u64, shared: u64| {
            Some(GpuMemory {
                dedicated: dedicated << 10,
                shared: shared << 10,
            })
        };
        // amdgpu writes the same figure under its old and new name.
        assert_eq!(
            memory(
                "drm-memory-vram:\t2048 KiB\ndrm-memory-gtt: \t512 KiB\n\
                 drm-memory-cpu: \t64 KiB\ndrm-total-vram:\t4096 KiB\n\
                 drm-resident-vram:\t2048 KiB\ndrm-resident-gtt:\t512 KiB\n"
            ),
            kib(2048, 512)
        );
        assert_eq!(memory("drm-memory-vram:\t1 MiB\n"), kib(1024, 0));
        // Intel: bytes without a unit, regions numbered.
        assert_eq!(
            memory("drm-resident-system0:\t1024\ndrm-resident-local0:\t2 KiB\n"),
            kib(2, 1)
        );
        assert_eq!(memory("drm-engine-render:\t5 ns\n"), None, "unknown");
    }

    #[test]
    fn parses_fdinfo_and_computes_usage() {
        let before = parse_fdinfo(
            "pos:\t0\nflags:\t02100002\ndrm-driver:\ti915\ndrm-client-id:\t7\n\
             drm-pdev:\t0000:00:02.0\ndrm-engine-render:\t1000000000 ns\n\
             drm-engine-capacity-video:\t2\ndrm-engine-video:\t0 ns\n",
        )
        .expect("a DRM client");
        assert_eq!(before.id, 7);
        assert_eq!(before.pdev, "0000:00:02.0");
        assert_eq!(before.capacity.get("video"), Some(&2));

        let mut after = before.clone();
        after.busy_ns.insert("render".into(), 1_500_000_000);
        after.busy_ns.insert("video".into(), 1_000_000_000);
        let mut usage = client_usage(&before, &after, 2.0);
        usage.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(usage, vec![("render".into(), 0.25), ("video".into(), 0.25)]);

        assert_eq!(
            parse_fdinfo("pos:\t0\nflags:\t0\n"),
            None,
            "not a DRM client"
        );
    }

    #[test]
    fn computes_usage_from_cycles() {
        let parse = |busy: u64, total: u64| {
            parse_fdinfo(&format!(
                "drm-client-id: 3\ndrm-pdev: 0000:03:00.0\n\
                 drm-cycles-rcs: {busy}\ndrm-total-cycles-rcs: {total}\n"
            ))
            .expect("a DRM client")
        };
        let usage = client_usage(&parse(100, 1000), &parse(400, 2000), 1.0);
        assert_eq!(usage, vec![("rcs".into(), 0.3)]);
    }
}
