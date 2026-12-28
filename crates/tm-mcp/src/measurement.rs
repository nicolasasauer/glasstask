//! Measuring one program: an assistant starts a measurement, the server
//! records the program's use (and the computer's) at a fixed interval until
//! it is stopped, then sums it up and exports it.
//!
//! What is recorded is the list [`METRICS`]: a new value is one entry there
//! and appears in the summary, the points and both file formats.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tm_core::export::csv_field;
use tm_core::history_store::StoredEvent;
use tm_core::process_frames::ProcessFrames;
use tm_core::{GpuSnapshot, ProcessSnapshot, SystemSnapshot};

use crate::tools::{int_arg, now_ms, num_arg, program_key, str_arg, Sampler, NO_FRAME_RATES};

const MIB: f64 = 1024.0 * 1024.0;
const KIB: f64 = 1024.0;

/// Finished measurements kept in memory for a later summary or export.
const KEEP_FINISHED: usize = 5;
/// A measurement ends by itself once its program has been gone this long.
const GONE_AFTER: Duration = Duration::from_secs(60);
/// How often a running measurement checks that it is still allowed.
const CHECK_ALLOWED_EVERY: Duration = Duration::from_secs(5);

// --- what is measured --------------------------------------------------------

/// One moment: the whole system and the measured program's processes.
pub struct Reading<'a> {
    pub system: &'a SystemSnapshot,
    /// The program's processes; empty while it isn't running.
    pub program: Vec<&'a ProcessSnapshot>,
}

/// A recorded value.
pub struct Metric {
    /// Its name in the summary and the files, unit included.
    pub name: &'static str,
    pub description: &'static str,
    /// Reads it; `None` where it isn't available (never 0 instead).
    pub read: fn(&Reading) -> Option<f64>,
    /// For values that describe a time a little before the reading (frames,
    /// see [`FramesSnapshot::timestamp_ms`]): they go to the sample of that
    /// time. Should two readings meet there, this joins the earlier and the
    /// later value.
    late: Option<fn(f64, f64) -> f64>,
}

/// A value of the program's frames, which arrive late.
const fn frames(
    name: &'static str,
    description: &'static str,
    read: fn(&Reading) -> Option<f64>,
    join: fn(f64, f64) -> f64,
) -> Metric {
    Metric {
        name,
        description,
        read,
        late: Some(join),
    }
}

const fn metric(
    name: &'static str,
    description: &'static str,
    read: fn(&Reading) -> Option<f64>,
) -> Metric {
    Metric {
        name,
        description,
        read,
        late: None,
    }
}

/// Everything a measurement records, in the order of the files' columns:
/// first the program (`None` while it isn't running), then the computer.
pub const METRICS: &[Metric] = &[
    metric(
        "cpu_percent",
        "CPU use of the program: share of the whole machine, 0-100 (not percent of one core)",
        |r| program(r, |p| Some(f64::from(p.cpu_percent))),
    ),
    metric(
        "busiest_thread_percent",
        "Load of the program's busiest thread in percent of one logical processor, 0-100; near 100 it holds the program back",
        |r| {
            let threads = r.program.iter().filter_map(|p| p.busiest_thread_percent);
            max(threads.map(f64::from))
        },
    ),
    metric(
        "memory_mib",
        "Memory of the program in RAM (private working set on Windows, resident memory on Linux)",
        |r| program(r, |p| Some(p.memory_bytes as f64 / MIB)),
    ),
    metric(
        "gpu_percent",
        "GPU use of the program (its busiest engine), 0-100",
        |r| program(r, |p| p.gpu_percent.map(f64::from)).map(|v| v.min(100.0)),
    ),
    metric(
        "gpu_dedicated_mib",
        "Graphics memory of the program on the card (VRAM)",
        |r| program(r, |p| p.gpu_dedicated_bytes.map(|v| v as f64 / MIB)),
    ),
    metric(
        "gpu_shared_mib",
        "Main memory the GPU uses for the program",
        |r| program(r, |p| p.gpu_shared_bytes.map(|v| v as f64 / MIB)),
    ),
    frames(
        "fps",
        "Frames per second of the program",
        |r| drawing(r).map(|f| f64::from(f.fps)),
        |_, later| later,
    ),
    frames(
        "longest_frame_ms",
        "The longest frame since the sample before, in milliseconds: a stutter is a peak",
        |r| drawing(r)?.longest_ms.map(f64::from),
        f64::max,
    ),
    frames(
        "fps_1_percent_low",
        "Rate of the slowest hundredth of the frames over the minute before the sample; its minimum is the worst minute",
        |r| drawing(r).map(|f| f64::from(f.low_1_percent_fps)),
        |_, later| later,
    ),
    metric(
        "disk_read_kib_per_s",
        "KiB the program read per second",
        |r| program(r, |p| Some(p.disk_read_bytes_per_sec as f64 / KIB)),
    ),
    metric(
        "disk_write_kib_per_s",
        "KiB the program wrote per second",
        |r| program(r, |p| Some(p.disk_write_bytes_per_sec as f64 / KIB)),
    ),
    metric(
        "network_received_kib_per_s",
        "KiB the program received per second",
        |r| program(r, |p| p.net_received_bytes_per_sec.map(|v| v as f64 / KIB)),
    ),
    metric(
        "network_sent_kib_per_s",
        "KiB the program sent per second",
        |r| program(r, |p| p.net_sent_bytes_per_sec.map(|v| v as f64 / KIB)),
    ),
    metric(
        "system_cpu_percent",
        "CPU use of the whole computer, 0-100",
        |r| Some(f64::from(r.system.cpu.total)),
    ),
    metric(
        "system_memory_used_mib",
        "Memory in use on the whole computer",
        |r| Some(r.system.memory.used as f64 / MIB),
    ),
    metric("system_gpu_percent", "Use of the busiest GPU, 0-100", |r| {
        let gpus = r.system.gpus.as_ref()?;
        max(gpus.iter().filter_map(|g| g.usage()).map(f64::from))
    }),
    metric(
        "system_video_memory_used_mib",
        "Graphics memory in use by all programs, on the GPU with the most of it",
        |r| main_gpu(r)?.dedicated_used.map(|v| v as f64 / MIB),
    ),
    metric(
        "system_gpu_temperature_celsius",
        "Temperature of the GPU with the most graphics memory",
        |r| main_gpu(r)?.telemetry.celsius.map(f64::from),
    ),
    metric(
        "system_gpu_hotspot_celsius",
        "Temperature of the hottest spot on that GPU",
        |r| main_gpu(r)?.telemetry.hotspot_celsius.map(f64::from),
    ),
    metric("system_gpu_clock_mhz", "Clock of that GPU", |r| {
        main_gpu(r)?.telemetry.clock_mhz.map(f64::from)
    }),
    metric(
        "system_gpu_memory_clock_mhz",
        "Clock of that GPU's memory",
        |r| main_gpu(r)?.telemetry.memory_clock_mhz.map(f64::from),
    ),
    metric(
        "system_gpu_power_watts",
        "Power draw of that graphics card; of its chip alone where the card's isn't known",
        |r| main_gpu(r)?.telemetry.watts().map(f64::from),
    ),
    metric(
        "system_gpu_fan_rpm",
        "Fan speed of that graphics card; 0 for a fan that stands still",
        |r| main_gpu(r)?.telemetry.fan_rpm.map(f64::from),
    ),
    metric(
        "system_disk_active_percent",
        "Active time of the busiest drive, 0-100",
        |r| {
            let drives = r.system.drives.as_ref()?;
            max(drives.iter().map(|d| f64::from(d.active_percent)))
        },
    ),
    metric(
        "system_page_out_kib_per_s",
        "KiB per second written to swap / the page file (memory is running out)",
        |r| {
            let paging = r.system.paging.as_ref()?;
            paging.page_out_bytes_per_sec.map(|v| v as f64 / KIB)
        },
    ),
    metric(
        "measuring_cpu_percent",
        "CPU this measurement itself used (tm-mcp): share of the whole machine, 0-100",
        |r| {
            let own = std::process::id();
            let list = r.system.processes.as_ref()?;
            list.iter()
                .find(|p| p.pid == own)
                .map(|p| f64::from(p.cpu_percent))
        },
    ),
];

/// The frames of the program's process that draws the fastest.
fn drawing<'a>(r: &Reading<'a>) -> Option<&'a ProcessFrames> {
    let frames = r.system.frames.as_ref()?;
    frames
        .programs
        .iter()
        .filter(|f| r.program.iter().any(|p| p.pid == f.pid))
        .max_by(|a, b| a.average_fps.total_cmp(&b.average_fps))
}

/// The GPU with the most graphics memory: always the same one, unlike the
/// busiest.
fn main_gpu<'a>(r: &Reading<'a>) -> Option<&'a GpuSnapshot> {
    let gpus = r.system.gpus.as_ref()?;
    gpus.iter().max_by_key(|g| g.dedicated_total)
}

/// The sum over the program's processes of what is known; `None` if nothing is.
fn program(r: &Reading, value: impl Fn(&ProcessSnapshot) -> Option<f64>) -> Option<f64> {
    r.program
        .iter()
        .filter_map(|p| value(p))
        .fold(None, |sum, v| Some(sum.unwrap_or(0.0) + v))
}

fn max(values: impl Iterator<Item = f64>) -> Option<f64> {
    values.reduce(f64::max)
}

// --- the program -------------------------------------------------------------

/// Whose processes are measured.
#[derive(Debug, Clone, PartialEq)]
struct Target {
    /// The program's name as shown.
    name: String,
    /// Only this process; otherwise every process of the program, also ones
    /// that start later.
    pid: Option<u32>,
}

impl Target {
    /// Finds what the assistant asked for among the running processes.
    fn find(args: &Value, processes: &[ProcessSnapshot]) -> Result<Self, String> {
        if let Some(pid) = args.get("pid").and_then(Value::as_u64) {
            let p = processes
                .iter()
                .find(|p| u64::from(p.pid) == pid)
                .ok_or_else(|| format!("no process with pid {pid}"))?;
            return Ok(Self {
                name: p.name.clone(),
                pid: Some(p.pid),
            });
        }
        let asked = str_arg(args, "program").ok_or("program or pid is required")?;
        let key = program_key(asked);
        let named = |name: &str| Self {
            name: name.into(),
            pid: None,
        };
        if let Some(p) = processes.iter().find(|p| program_key(&p.name) == key) {
            return Ok(named(&p.name));
        }
        // Part of a name will do if it means only one program.
        let mut found: Vec<&str> = Vec::new();
        for p in processes
            .iter()
            .filter(|p| program_key(&p.name).contains(&key))
        {
            if !found.iter().any(|f| program_key(f) == program_key(&p.name)) {
                found.push(&p.name);
            }
        }
        match found[..] {
            [one] => Ok(named(one)),
            [] => Err(format!(
                "No running program is called \"{asked}\". Start it first, or find its \
                 name with list_processes."
            )),
            _ => Err(format!(
                "Several programs match \"{asked}\": {}. Name one of them.",
                found.join(", ")
            )),
        }
    }

    fn matches(&self, p: &ProcessSnapshot) -> bool {
        self.pid.is_none_or(|pid| pid == p.pid) && program_key(&p.name) == program_key(&self.name)
    }
}

// --- the recording -----------------------------------------------------------

struct Sample {
    timestamp_ms: u64,
    /// Since the start, from a clock that never jumps.
    elapsed: Duration,
    /// How many processes the program had; 0 while it wasn't running.
    processes: usize,
    /// One per entry of [`METRICS`].
    values: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    Stopped,
    TimeLimit,
    ProgramEnded,
    NotAllowed,
}

impl End {
    fn name(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::TimeLimit => "time_limit",
            Self::ProgramEnded => "program_ended",
            Self::NotAllowed => "turned_off_in_settings",
        }
    }
}

/// A measurement, running or finished.
pub struct Recording {
    id: u64,
    label: Option<String>,
    target: Target,
    interval: Duration,
    limit: Duration,
    started_ms: u64,
    ended: Option<(u64, End)>,
    samples: Vec<Sample>,
    /// The program's disk values counted all its I/O (Windows).
    disk_all_io: bool,
    /// Some reading had frame rates, if maybe of other programs only.
    frames_known: bool,
    /// Its results were given to the assistant or saved.
    delivered: bool,
}

impl Recording {
    fn add(&mut self, elapsed: Duration, snapshot: &SystemSnapshot) {
        let reading = Reading {
            system: snapshot,
            program: snapshot
                .processes
                .iter()
                .flatten()
                .filter(|p| self.target.matches(p))
                .collect(),
        };
        self.disk_all_io |= snapshot.process_disk_all_io;
        self.frames_known |= snapshot.frames.is_some();
        let read = |m: &Metric| (m.read)(&reading).filter(|v| v.is_finite());
        self.samples.push(Sample {
            timestamp_ms: snapshot.timestamp_ms,
            elapsed,
            processes: reading.program.len(),
            values: METRICS
                .iter()
                .map(|m| read(m).filter(|_| m.late.is_none()))
                .collect(),
        });
        // Late values: as many samples back as they are old. Counted in
        // samples, not looked up by time, so jitter doesn't shift them.
        let Some(frames) = &snapshot.frames else {
            return;
        };
        let age = snapshot.timestamp_ms.saturating_sub(frames.timestamp_ms);
        let back = (age as f64 / self.interval.as_secs_f64() / 1000.0) as usize;
        // From before the start otherwise.
        let Some(at) = (self.samples.len() - 1).checked_sub(back) else {
            return;
        };
        for (i, m) in METRICS.iter().enumerate() {
            if let (Some(join), Some(v)) = (m.late, read(m)) {
                let slot = &mut self.samples[at].values[i];
                *slot = Some(slot.map_or(v, |earlier| join(earlier, v)));
            }
        }
    }

    /// Whether the program has been gone for [`GONE_AFTER`].
    fn program_gone(&self) -> bool {
        let last_seen = self
            .samples
            .iter()
            .rfind(|s| s.processes > 0)
            .map_or(Duration::ZERO, |s| s.elapsed);
        self.samples
            .last()
            .is_some_and(|s| s.elapsed.saturating_sub(last_seen) >= GONE_AFTER)
    }

    fn end_ms(&self) -> u64 {
        self.ended.map_or_else(now_ms, |(ms, _)| ms)
    }

    /// What was measured and its statistics.
    fn summary(&self, notes: &[StoredEvent]) -> Value {
        let mut values = Map::new();
        let mut unavailable = Vec::new();
        for (i, m) in METRICS.iter().enumerate() {
            match Stats::of(self.samples.iter().map(|s| (s.timestamp_ms, s.values[i]))) {
                Some(s) => {
                    values.insert(m.name.into(), s.to_json());
                }
                None => unavailable.push(m.name),
            }
        }
        let mut out = json!({
            "id": self.id,
            "program": self.target.name,
            "state": if self.ended.is_some() { "finished" } else { "running" },
            "started": local_time(self.started_ms),
            "time_zone": time_zone(self.started_ms),
            "duration_seconds": self.end_ms().saturating_sub(self.started_ms) / 1000,
            "interval_seconds": self.interval.as_secs_f64(),
            "samples": self.samples.len(),
            "samples_program_running": self.samples.iter().filter(|s| s.processes > 0).count(),
            "values": values,
            "not_available": unavailable,
        });
        let o = out.as_object_mut().expect("object");
        if let Some(pid) = self.target.pid {
            o.insert("pid".into(), json!(pid));
        }
        if let Some(label) = &self.label {
            o.insert("label".into(), json!(label));
        }
        if let Some((ms, end)) = self.ended {
            o.insert("ended".into(), json!(local_time(ms)));
            o.insert("ended_because".into(), json!(end.name()));
        }
        if self.disk_all_io {
            o.insert(
                "disk_note".into(),
                json!("The program's disk values count all its I/O (network and devices too), not only the disk."),
            );
        }
        if !self.frames_known && !self.samples.is_empty() {
            o.insert("frame_rate_note".into(), json!(NO_FRAME_RATES));
        }
        if !notes.is_empty() {
            o.insert(
                "notes".into(),
                notes
                    .iter()
                    .map(|n| json!({"time": local_time(n.timestamp_ms), "text": n.detail}))
                    .collect(),
            );
        }
        out
    }

    /// The course of the values `names`, in at most `count` steps with the
    /// average and the highest value of each.
    fn points(&self, count: usize, names: &[&str]) -> Vec<Value> {
        let per_step = self.samples.len().div_ceil(count.max(1)).max(1);
        self.samples
            .chunks(per_step)
            .map(|chunk| {
                let mut m = Map::new();
                m.insert("time".into(), json!(local_time(chunk[0].timestamp_ms)));
                m.insert(
                    "elapsed_seconds".into(),
                    json!(round(chunk[0].elapsed.as_secs_f64())),
                );
                for (i, metric) in METRICS.iter().enumerate() {
                    if !names.contains(&metric.name) {
                        continue;
                    }
                    let stats = Stats::of(chunk.iter().map(|s| (s.timestamp_ms, s.values[i])));
                    m.insert(
                        metric.name.into(),
                        stats.map_or(Value::Null, |s| {
                            if chunk.len() == 1 {
                                json!(round(s.avg))
                            } else {
                                json!({"avg": round(s.avg), "max": round(s.max)})
                            }
                        }),
                    );
                }
                Value::Object(m)
            })
            .collect()
    }

    /// `glasstask-measurement-game-2026-12-28_1304-1310`, in local time.
    fn file_stem(&self) -> String {
        let program: String = program_key(&self.target.name)
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .take(40)
            .collect();
        let time = |ms, format| local(ms).strftime(format).to_string();
        let (start, end) = (self.started_ms, self.end_ms());
        let same_day = time(start, "%F") == time(end, "%F");
        format!(
            "glasstask-measurement-{}-{}-{}",
            program.trim_matches('-'),
            time(start, "%F_%H%M"),
            time(end, if same_day { "%H%M" } else { "%F_%H%M" }),
        )
    }

    /// Writes every sample as a table (see `docs/EXPORT.md`).
    fn write_csv(&self, out: &mut impl Write) -> io::Result<()> {
        let header: Vec<&str> = columns().map(|(name, _)| name).collect();
        write!(out, "{}\r\n", header.join(","))?;
        for s in &self.samples {
            let cells: Vec<String> = row(s)
                .into_iter()
                .map(|v| match v {
                    Value::Null => String::new(),
                    Value::String(s) => csv_field(&s),
                    other => other.to_string(),
                })
                .collect();
            write!(out, "{}\r\n", cells.join(","))?;
        }
        Ok(())
    }

    /// Writes the statistics as a table: one row per value.
    fn write_summary_csv(&self, out: &mut impl Write) -> io::Result<()> {
        write!(out, "value,avg,min,max,p95,max_at,samples\r\n")?;
        for (i, m) in METRICS.iter().enumerate() {
            match Stats::of(self.samples.iter().map(|s| (s.timestamp_ms, s.values[i]))) {
                Some(s) => write!(
                    out,
                    "{},{},{},{},{},{},{}\r\n",
                    m.name,
                    round(s.avg),
                    round(s.min),
                    round(s.max),
                    round(s.p95),
                    local_time(s.max_at_ms),
                    s.count
                )?,
                // Not available: empty cells, not 0.
                None => write!(out, "{},,,,,,0\r\n", m.name)?,
            }
        }
        Ok(())
    }

    /// Writes the summary, what each column means, and every sample.
    fn write_json(&self, notes: &[StoredEvent], out: &mut impl Write) -> io::Result<()> {
        let columns: Vec<(&str, &str)> = columns().collect();
        writeln!(out, "{{")?;
        writeln!(out, "  \"format\": \"glasstask-export\",")?;
        writeln!(out, "  \"version\": 1,")?;
        writeln!(out, "  \"kind\": \"measurement\",")?;
        writeln!(
            out,
            "  \"exported_at_utc\": \"{}\",",
            tm_core::export::iso_utc(now_ms())
        )?;
        writeln!(out, "  \"summary\": {},", self.summary(notes))?;
        writeln!(out, "  \"columns\": [")?;
        for (i, (name, description)) in columns.iter().enumerate() {
            let comma = if i + 1 < columns.len() { "," } else { "" };
            writeln!(
                out,
                "    {{\"name\": {}, \"description\": {}}}{comma}",
                json!(name),
                json!(description)
            )?;
        }
        writeln!(out, "  ],")?;
        write!(out, "  \"rows\": [")?;
        for (i, s) in self.samples.iter().enumerate() {
            let fields: Vec<String> = columns
                .iter()
                .zip(row(s))
                .map(|((name, _), v)| format!("{}: {v}", json!(name)))
                .collect();
            let comma = if i == 0 { "" } else { "," };
            write!(out, "{comma}\n    {{{}}}", fields.join(", "))?;
        }
        writeln!(out, "\n  ]")?;
        writeln!(out, "}}")
    }

    /// Saves the measurement in `dir` under new names; returns the files.
    fn save(&self, dir: &Path, csv: bool, notes: &[StoredEvent]) -> io::Result<Vec<PathBuf>> {
        std::fs::create_dir_all(dir)?;
        let stem = self.file_stem();
        let mut files = Vec::new();
        if csv {
            files.push(write_new(dir, &stem, ".csv", |out| self.write_csv(out))?);
            files.push(write_new(dir, &stem, "-summary.csv", |out| {
                self.write_summary_csv(out)
            })?);
        } else {
            files.push(write_new(dir, &stem, ".json", |out| {
                self.write_json(notes, out)
            })?);
        }
        Ok(files)
    }
}

/// The files' columns: the moment, then every metric.
fn columns() -> impl Iterator<Item = (&'static str, &'static str)> {
    [
        (
            "time",
            "When it was measured: local time with its offset from UTC, ISO 8601",
        ),
        (
            "timestamp_ms",
            "The same, milliseconds since 1970-01-01 UTC",
        ),
        ("elapsed_seconds", "Seconds since the measurement started"),
        (
            "processes",
            "How many processes the program had; 0 while it wasn't running",
        ),
    ]
    .into_iter()
    .chain(METRICS.iter().map(|m| (m.name, m.description)))
}

/// A sample's cells, one per entry of [`columns`].
fn row(s: &Sample) -> Vec<Value> {
    let mut cells = vec![
        json!(local_time(s.timestamp_ms)),
        json!(s.timestamp_ms),
        json!(round(s.elapsed.as_secs_f64())),
        json!(s.processes),
    ];
    cells.extend(s.values.iter().map(|v| json!(v.map(round))));
    cells
}

/// Writes a file that didn't exist before; never overwrites one.
fn write_new(
    dir: &Path,
    stem: &str,
    ending: &str,
    write: impl Fn(&mut io::BufWriter<std::fs::File>) -> io::Result<()>,
) -> io::Result<PathBuf> {
    for n in 1.. {
        let number = if n == 1 {
            String::new()
        } else {
            format!("-{n}")
        };
        let path = dir.join(format!("{stem}{number}{ending}"));
        let file = match std::fs::File::create_new(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 1000 => continue,
            Err(e) => return Err(e),
        };
        let mut out = io::BufWriter::new(file);
        write(&mut out)?;
        out.flush()?;
        return Ok(path);
    }
    unreachable!("the loop returns")
}

/// Statistics of one value over the samples that have it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Stats {
    count: usize,
    avg: f64,
    min: f64,
    max: f64,
    max_at_ms: u64,
    /// 95 % of the samples are at or below this measured value.
    p95: f64,
}

impl Stats {
    fn of(values: impl Iterator<Item = (u64, Option<f64>)>) -> Option<Self> {
        let known: Vec<(u64, f64)> = values.filter_map(|(ms, v)| Some((ms, v?))).collect();
        let mut sorted: Vec<f64> = known.iter().map(|k| k.1).collect();
        sorted.sort_by(f64::total_cmp);
        let (min, max) = (*sorted.first()?, *sorted.last()?);
        let count = sorted.len();
        Some(Self {
            count,
            avg: sorted.iter().sum::<f64>() / count as f64,
            min,
            max,
            max_at_ms: known.iter().find(|k| k.1 == max)?.0,
            // Nearest rank: ceil(0.95 n), in whole numbers.
            p95: sorted[(count * 95).div_ceil(100) - 1],
        })
    }

    fn to_json(self) -> Value {
        json!({
            "avg": round(self.avg),
            "min": round(self.min),
            "max": round(self.max),
            "max_at": local_time(self.max_at_ms),
            "p95": round(self.p95),
        })
    }
}

fn round(v: f64) -> f64 {
    // + 0.0 turns -0 into 0.
    (v * 100.0).round() / 100.0 + 0.0
}

fn local(ms: u64) -> jiff::ZonedDateTime {
    i64::try_from(ms)
        .ok()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .unwrap_or_default()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
}

/// `2026-12-28T13:04:06.123+01:00`.
fn local_time(ms: u64) -> String {
    local(ms).strftime("%FT%T%.3f%:z").to_string()
}

fn time_zone(ms: u64) -> Value {
    let t = local(ms);
    json!({
        "name": t.time_zone().iana_name(),
        "utc_offset": t.strftime("%:z").to_string(),
    })
}

// --- starting and stopping ---------------------------------------------------

type Shared = Arc<Mutex<Recording>>;

struct Running {
    recording: Shared,
    stop: mpsc::Sender<()>,
    thread: JoinHandle<()>,
}

/// The measurements of this server: at most one running, and the last few
/// finished ones.
pub struct Measurements {
    running: Option<Running>,
    finished: VecDeque<Shared>,
    next_id: u64,
    /// Whether the user's settings still allow measuring.
    allowed: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Where exports go; `None` if there is no such folder.
    folder: Option<PathBuf>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Measurements {
    pub fn new(allowed: Arc<dyn Fn() -> bool + Send + Sync>, folder: Option<PathBuf>) -> Self {
        Self {
            running: None,
            finished: VecDeque::new(),
            next_id: 1,
            allowed,
            folder,
        }
    }

    /// Moves a measurement that ended by itself to the finished ones.
    fn tidy(&mut self) {
        if self
            .running
            .as_ref()
            .is_some_and(|r| r.thread.is_finished())
        {
            self.finish();
        }
    }

    /// Ends the running measurement, if any.
    fn finish(&mut self) -> Option<Shared> {
        let r = self.running.take()?;
        // Fails if it just ended by itself, which is as good.
        let _ = r.stop.send(());
        let _ = r.thread.join();
        // Should its thread have died, it ends here.
        lock(&r.recording)
            .ended
            .get_or_insert((now_ms(), End::Stopped));
        self.finished.push_back(r.recording.clone());
        while self.finished.len() > KEEP_FINISHED {
            self.finished.pop_front();
        }
        Some(r.recording)
    }

    pub fn start(&mut self, args: &Value, sampler: &Arc<Mutex<Sampler>>) -> Result<Value, String> {
        self.tidy();
        if let Some(r) = &self.running {
            let r = lock(&r.recording);
            return Err(format!(
                "Measurement {} of {} is still running. Stop it first with measurement_stop.",
                r.id, r.target.name
            ));
        }
        let interval =
            Duration::from_secs_f64(num_arg(args, "interval_seconds", 1.0).clamp(0.5, 60.0));
        let limit =
            Duration::from_secs_f64(num_arg(args, "max_minutes", 120.0).clamp(1.0, 1440.0) * 60.0);
        // Also the reading the first sample's rates are counted from.
        let now = lock(sampler).snapshot()?;
        let target = Target::find(args, now.processes.as_deref().unwrap_or_default())?;
        let id = self.next_id;
        let recording = Arc::new(Mutex::new(Recording {
            id,
            label: str_arg(args, "label").map(|l| l.chars().take(200).collect()),
            target,
            interval,
            limit,
            started_ms: now_ms(),
            ended: None,
            samples: Vec::new(),
            disk_all_io: false,
            frames_known: false,
            delivered: false,
        }));
        let (stop, stopped) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("measurement".into())
            .spawn({
                let (recording, sampler) = (recording.clone(), sampler.clone());
                let allowed = self.allowed.clone();
                move || record(&recording, &sampler, &stopped, &*allowed)
            })
            .map_err(|e| format!("cannot start measuring: {e}"))?;
        self.next_id += 1;
        let r = lock(&recording);
        let out = json!({
            "id": id,
            "program": r.target.name,
            "pid": r.target.pid,
            "started": local_time(r.started_ms),
            "time_zone": time_zone(r.started_ms),
            "interval_seconds": interval.as_secs_f64(),
            "ends_by_itself_after_minutes": limit.as_secs_f64() / 60.0,
            "records": METRICS.iter().map(|m| m.name).collect::<Vec<_>>(),
        });
        drop(r);
        self.running = Some(Running {
            recording,
            stop,
            thread,
        });
        Ok(out)
    }

    /// The measurement with the asked id, else the running or last one.
    fn find(&mut self, args: &Value) -> Result<Shared, String> {
        self.tidy();
        let mut all = self
            .running
            .iter()
            .map(|r| &r.recording)
            .chain(self.finished.iter().rev());
        let found = match args.get("id").and_then(Value::as_u64) {
            Some(id) => all.find(|r| lock(r).id == id),
            None => all.next(),
        };
        found.cloned().ok_or_else(|| {
            "There is no such measurement. Start one with measurement_start; the last few \
             are kept until the assistant closes."
                .into()
        })
    }

    pub fn stop(&mut self, notes: impl Fn(u64, u64) -> Vec<StoredEvent>) -> Result<Value, String> {
        self.tidy();
        let recording = match self.finish() {
            Some(r) => r,
            // It ended by itself (time limit, program closed): its result
            // is what the assistant is after.
            None => match self.finished.back() {
                Some(r) if !lock(r).delivered => r.clone(),
                _ => return Err("No measurement is running.".into()),
            },
        };
        let mut r = lock(&recording);
        r.delivered = true;
        Ok(r.summary(&notes(r.started_ms, r.end_ms())))
    }

    pub fn result(
        &mut self,
        args: &Value,
        notes: impl Fn(u64, u64) -> Vec<StoredEvent>,
    ) -> Result<Value, String> {
        let recording = self.find(args)?;
        let mut r = lock(&recording);
        r.delivered |= r.ended.is_some();
        let mut out = r.summary(&notes(r.started_ms, r.end_ms()));
        if args.get("points").and_then(Value::as_u64).unwrap_or(0) > 0 {
            let names: Vec<&str> = match args.get("values").and_then(Value::as_array) {
                Some(list) => list.iter().filter_map(Value::as_str).collect(),
                None => vec!["cpu_percent", "memory_mib", "gpu_percent"],
            };
            if let Some(unknown) = names.iter().find(|n| METRICS.iter().all(|m| m.name != **n)) {
                return Err(format!("unknown value: {unknown}"));
            }
            out["points"] = json!(r.points(int_arg(args, "points", 60, 240), &names));
        }
        Ok(out)
    }

    pub fn export(
        &mut self,
        args: &Value,
        notes: impl Fn(u64, u64) -> Vec<StoredEvent>,
    ) -> Result<Value, String> {
        let csv = match str_arg(args, "format").unwrap_or("csv") {
            "csv" => true,
            "json" => false,
            other => return Err(format!("unknown format: {other} (csv or json)")),
        };
        let recording = self.find(args)?;
        let folder = self
            .folder
            .clone()
            .ok_or("There is no documents folder to save to.")?;
        let mut r = lock(&recording);
        if r.samples.is_empty() {
            return Err("Nothing has been measured yet.".into());
        }
        let files = r
            .save(&folder, csv, &notes(r.started_ms, r.end_ms()))
            .map_err(|e| format!("cannot save in {}: {e}", folder.display()))?;
        r.delivered |= r.ended.is_some();
        Ok(json!({
            "id": r.id,
            "samples": r.samples.len(),
            "files": files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>(),
        }))
    }

    /// The assistant closes: ends the running measurement and, if `save`,
    /// keeps what nobody has seen yet as JSON files.
    pub fn close(&mut self, save: bool, notes: impl Fn(u64, u64) -> Vec<StoredEvent>) {
        self.finish();
        let Some(folder) = self.folder.as_ref().filter(|_| save) else {
            return;
        };
        for r in &self.finished {
            let r = lock(r);
            if !r.delivered && !r.samples.is_empty() {
                // Nobody is left to tell about a failure.
                let _ = r.save(folder, false, &notes(r.started_ms, r.end_ms()));
            }
        }
    }
}

/// Takes the samples until the measurement ends.
fn record(
    recording: &Mutex<Recording>,
    sampler: &Mutex<Sampler>,
    stopped: &mpsc::Receiver<()>,
    allowed: &dyn Fn() -> bool,
) {
    let (interval, limit) = {
        let r = lock(recording);
        (r.interval, r.limit)
    };
    lock(sampler).keep_fresh(Some(interval));
    let start = Instant::now();
    let mut due = interval;
    let mut checked = Duration::ZERO;
    let end = loop {
        // On a fixed grid, so late samples don't add up to a drift.
        let wait = due.saturating_sub(start.elapsed());
        match stopped.recv_timeout(wait) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break End::Stopped,
        }
        let elapsed = start.elapsed();
        if elapsed - checked >= CHECK_ALLOWED_EVERY {
            checked = elapsed;
            if !allowed() {
                break End::NotAllowed;
            }
        }
        {
            let mut sampler = lock(sampler);
            // The collector exists since the start, so this can't fail.
            if let Ok(snapshot) = sampler.sample() {
                let mut r = lock(recording);
                r.add(elapsed, snapshot);
                if r.program_gone() {
                    break End::ProgramEnded;
                }
            }
        }
        due = next_due(due, start.elapsed(), interval);
        if due > limit {
            break End::TimeLimit;
        }
    };
    lock(sampler).keep_fresh(None);
    lock(recording).ended = Some((now_ms(), end));
}

/// The next point on the grid after `due`; points already missed (a busy or
/// suspended computer) are left out instead of caught up on.
fn next_due(due: Duration, elapsed: Duration, interval: Duration) -> Duration {
    let mut next = due + interval;
    if next < elapsed {
        let missed = (elapsed - due).as_nanos() / interval.as_nanos();
        next = due + interval * (missed as u32 + 1);
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, name: &str, cpu: f32) -> ProcessSnapshot {
        ProcessSnapshot {
            pid,
            parent_pid: None,
            name: name.into(),
            exe_path: None,
            cpu_percent: cpu,
            memory_bytes: 100 << 20,
            disk_read_bytes_per_sec: 2048,
            disk_write_bytes_per_sec: 0,
            gpu_percent: None,
            start_time_s: 0,
            swap_bytes: None,
            net_received_bytes_per_sec: None,
            net_sent_bytes_per_sec: None,
            gpu_dedicated_bytes: None,
            gpu_shared_bytes: None,
            busiest_thread_percent: None,
        }
    }

    fn snapshot(timestamp_ms: u64, processes: Vec<ProcessSnapshot>) -> SystemSnapshot {
        SystemSnapshot {
            timestamp_ms,
            cpu: tm_core::CpuSnapshot {
                total: 30.0,
                per_core: vec![30.0],
            },
            memory: tm_core::MemorySnapshot {
                used: 1 << 30,
                total: 4 << 30,
                swap_used: 0,
                swap_total: 0,
            },
            process_count: processes.len(),
            processes: Some(processes),
            paging: None,
            drives: None,
            networks: None,
            gpus: None,
            sensors: None,
            frames: None,
            process_disk_all_io: false,
        }
    }

    const START: u64 = 1_796_913_125_000;

    fn recording(name: &str) -> Recording {
        Recording {
            id: 1,
            label: None,
            target: Target {
                name: name.into(),
                pid: None,
            },
            interval: Duration::from_secs(1),
            limit: Duration::from_secs(60),
            started_ms: START,
            ended: Some((START + 90_000, End::Stopped)),
            samples: Vec::new(),
            disk_all_io: false,
            frames_known: false,
            delivered: false,
        }
    }

    #[test]
    fn records_the_graphics_card_threads_and_graphics_memory() {
        let gpu = |name: &str, total: u64, celsius: Option<f32>| GpuSnapshot {
            id: name.into(),
            name: name.into(),
            engines: Vec::new(),
            dedicated_used: None,
            dedicated_total: Some(total),
            shared_used: None,
            shared_total: None,
            telemetry: tm_core::GpuTelemetry {
                celsius,
                chip_watts: Some(80.0),
                fan_rpm: Some(0),
                ..Default::default()
            },
        };
        let part = |pid, thread, bytes| ProcessSnapshot {
            busiest_thread_percent: thread,
            gpu_dedicated_bytes: bytes,
            ..process(pid, "game.exe", 5.0)
        };
        let mut s = snapshot(
            START + 1000,
            vec![
                part(1, Some(97.0), Some(1 << 30)),
                part(2, Some(12.0), Some(1 << 20)),
                part(3, None, None),
            ],
        );
        s.gpus = Some(vec![
            gpu("card", 8 << 30, None),
            gpu("chipset", 1 << 20, Some(50.0)),
        ]);
        let mut r = recording("game.exe");
        r.add(Duration::from_secs(1), &s);
        let out = r.summary(&[]);
        let max = |name: &str| out["values"][name]["max"].as_f64();
        // The fullest thread, not the threads of all processes added up.
        assert_eq!(max("busiest_thread_percent"), Some(97.0));
        assert_eq!(max("gpu_dedicated_mib"), Some(1025.0));
        assert_eq!(max("system_gpu_power_watts"), Some(80.0));
        assert_eq!(max("system_gpu_fan_rpm"), Some(0.0), "stands still");
        // Not the other GPU's, and not 0.
        assert_eq!(max("system_gpu_temperature_celsius"), None);
        let missing = out["not_available"].as_array().unwrap();
        for name in ["system_gpu_temperature_celsius", "gpu_shared_mib", "fps"] {
            assert!(missing.contains(&json!(name)), "{name}");
        }
        assert!(out["frame_rate_note"].is_string(), "says why");
    }

    /// Frames are reported 3.5 seconds late: a stutter belongs to the
    /// sample of its own time, next to the CPU and GPU of that moment.
    #[test]
    fn frames_go_to_the_sample_they_happened_in() {
        let record = |interval_ms: u64, stutter_at: u64, late_by: &dyn Fn(u64) -> u64| {
            let mut r = recording("game.exe");
            r.interval = Duration::from_millis(interval_ms);
            for n in 1..=12 {
                let at = START + n * interval_ms;
                let end_of = |n: u64| START + n * interval_ms - late_by(n);
                let end = end_of(n);
                // Whether the stutter ended since the reading before.
                let stutter = START + stutter_at;
                let stutters = end_of(n - 1) < stutter && stutter <= end;
                let mut s = snapshot(at, vec![process(7, "game.exe", 1.0)]);
                s.frames = Some(tm_core::FramesSnapshot {
                    timestamp_ms: end,
                    programs: [(7, "game.exe"), (8, "video.exe")]
                        .map(|(pid, name)| ProcessFrames {
                            pid,
                            name: name.into(),
                            fps: 60.0,
                            longest_ms: Some(if stutters { 200.0 } else { 17.0 }),
                            average_fps: if pid == 8 { 144.0 } else { 60.0 },
                            low_1_percent_fps: 40.0,
                            span_longest_ms: 200.0,
                            span_s: 60.0,
                        })
                        .to_vec(),
                });
                r.add(Duration::from_millis(n * interval_ms), &s);
            }
            r
        };
        let column = |r: &Recording, name: &str| -> Vec<Option<f64>> {
            let i = METRICS.iter().position(|m| m.name == name).unwrap();
            r.samples.iter().map(|s| s.values[i]).collect()
        };
        // Whatever the few milliseconds of jitter on top.
        let r = record(1000, 2000, &|n| 3500 + n % 7);
        let longest = column(&r, "longest_frame_ms");
        assert_eq!(longest[9..], [None; 3], "not in yet");
        assert!(longest[..9].iter().all(Option::is_some), "{longest:?}");
        let peak = longest.iter().position(|v| *v == Some(200.0)).unwrap();
        assert_eq!(r.samples[peak].timestamp_ms, START + 3000);
        assert_eq!(r.summary(&[])["values"]["fps"]["avg"], 60.0);
        assert!(r.summary(&[]).get("frame_rate_note").is_none());

        // At half a second too, every sample but the last gets its frames.
        let r = record(500, 2000, &|n| 3500 + n % 7);
        let fps = column(&r, "fps");
        assert!(fps[..5].iter().all(Option::is_some), "{fps:?}");
        assert_eq!(fps[5..], [None; 7]);

        // Two readings in one sample: the stutter stays.
        let r = record(1000, 1400, &|n| if n == 6 { 4100 } else { 3500 });
        assert!(column(&r, "longest_frame_ms").contains(&Some(200.0)));

        // Longer intervals than the delay: nothing to move.
        let r = record(5000, 2000, &|_| 3500);
        assert!(column(&r, "fps").iter().all(Option::is_some));
    }

    /// The program at 1, 2, … `cpu.len()` seconds; `None`: not running.
    fn recorded(cpu: &[Option<f32>]) -> Recording {
        let mut r = recording("game.exe");
        for (i, cpu) in cpu.iter().enumerate() {
            let s = i as u64 + 1;
            let list = cpu.map(|c| process(7, "game.exe", c)).into_iter().collect();
            r.add(Duration::from_secs(s), &snapshot(START + s * 1000, list));
        }
        r
    }

    fn text(write: impl Fn(&mut Vec<u8>) -> io::Result<()>) -> String {
        let mut out = Vec::new();
        write(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn statistics_name_the_average_peak_and_95th_percentile() {
        let s = Stats::of((1..=100).map(|v| (v, Some(v as f64)))).unwrap();
        assert_eq!((s.avg, s.min, s.max, s.p95), (50.5, 1.0, 100.0, 95.0));
        assert_eq!((s.max_at_ms, s.count), (100, 100));
        let s = Stats::of([(1, Some(4.0)), (2, None)].into_iter()).unwrap();
        assert_eq!((s.avg, s.p95, s.count), (4.0, 4.0, 1));
        // A single spike in 20 samples is the maximum, not the percentile.
        let s = Stats::of((0..20).map(|i| (i, Some(if i == 3 { 90.0 } else { 5.0 })))).unwrap();
        assert_eq!((s.max, s.p95, s.max_at_ms), (90.0, 5.0, 3));
        assert_eq!(Stats::of([(1, None)].into_iter()), None);
    }

    #[test]
    fn adds_up_the_processes_of_the_program_only() {
        let mut r = recording("Game.exe");
        let list = vec![
            process(1, "game.exe", 10.0),
            process(2, "Game.exe", 5.0),
            process(3, "gamebar.exe", 50.0),
        ];
        r.add(Duration::from_secs(1), &snapshot(START, list));
        let s = r.summary(&[]);
        assert_eq!(s["values"]["cpu_percent"]["avg"], 15.0);
        assert_eq!(s["values"]["memory_mib"]["avg"], 200.0);
        assert_eq!(r.samples[0].processes, 2);
    }

    #[test]
    fn what_is_not_available_is_named_and_never_zero() {
        let r = recorded(&[Some(10.0), Some(20.0)]);
        let s = r.summary(&[]);
        let missing = s["not_available"].as_array().unwrap();
        for name in [
            "gpu_percent",
            "network_sent_kib_per_s",
            "system_gpu_percent",
        ] {
            assert!(missing.contains(&json!(name)), "{name}");
            assert!(s["values"].get(name).is_none(), "{name}");
        }
        assert_eq!(s["values"]["cpu_percent"]["avg"], 15.0);
        let summary = text(|out| r.write_summary_csv(out));
        assert!(summary.contains("\r\ngpu_percent,,,,,,0\r\n"), "{summary}");
    }

    #[test]
    fn a_closed_program_leaves_gaps_not_zeros() {
        let r = recorded(&[Some(10.0), None, Some(30.0)]);
        let s = r.summary(&[]);
        assert_eq!(s["samples"], 3);
        assert_eq!(s["samples_program_running"], 2);
        assert_eq!(s["values"]["cpu_percent"]["avg"], 20.0);
        assert_eq!(s["values"]["cpu_percent"]["min"], 10.0);
    }

    #[test]
    fn ends_once_the_program_is_gone_for_a_minute() {
        let mut cpu = vec![Some(1.0); 5];
        cpu.extend([None; 59]);
        assert!(!recorded(&cpu).program_gone());
        cpu.push(None);
        assert!(recorded(&cpu).program_gone());
        cpu.push(Some(1.0));
        assert!(!recorded(&cpu).program_gone());
    }

    #[test]
    fn csv_has_one_row_per_sample_with_time_and_offset() {
        let r = recorded(&[Some(12.345), None]);
        let csv = text(|out| r.write_csv(out));
        let lines: Vec<&str> = csv.split("\r\n").collect();
        assert!(lines[0].starts_with(
            "time,timestamp_ms,elapsed_seconds,processes,cpu_percent,busiest_thread_percent,memory_mib,"
        ));
        let cells: Vec<&str> = lines[1].split(',').collect();
        assert_eq!(cells.len(), columns().count());
        let time: jiff::Timestamp = cells[0].parse().expect("a time with its offset");
        assert_eq!(time.as_millisecond() as u64, START + 1000);
        assert_eq!(
            cells[1..7],
            ["1796913126000", "1.0", "1", "12.35", "", "100.0"]
        );
        assert!(lines[2].contains(",2.0,0,,,"), "{}", lines[2]);
        assert_eq!((lines.len(), lines[3]), (4, ""));
    }

    #[test]
    fn json_holds_summary_columns_and_rows() {
        let r = recorded(&[Some(10.0), Some(20.0)]);
        let note = StoredEvent {
            timestamp_ms: START + 1500,
            kind: "note".into(),
            process: None,
            pid: None,
            percent: None,
            detail: Some("it \"stuttered\" here".into()),
        };
        let v: Value =
            serde_json::from_str(&text(|out| r.write_json(std::slice::from_ref(&note), out)))
                .unwrap();
        assert_eq!(v["kind"], "measurement");
        assert_eq!(v["rows"].as_array().unwrap().len(), 2);
        assert_eq!(v["rows"][1]["cpu_percent"], 20.0);
        assert_eq!(v["rows"][1]["gpu_percent"], Value::Null);
        assert_eq!(v["columns"].as_array().unwrap().len(), columns().count());
        assert_eq!(v["summary"]["values"]["cpu_percent"]["p95"], 20.0);
        assert_eq!(v["summary"]["notes"][0]["text"], "it \"stuttered\" here");
        assert!(v["summary"]["time_zone"]["utc_offset"].is_string());
        // Without samples it is still valid JSON.
        let empty = text(|out| recording("x").write_json(&[], out));
        let v: Value = serde_json::from_str(&empty).unwrap();
        assert_eq!(v["rows"], json!([]));
    }

    #[test]
    fn points_keep_the_peaks() {
        let r = recorded(&[Some(1.0), Some(9.0), Some(2.0), Some(4.0), Some(5.0)]);
        let p = r.points(3, &["cpu_percent"]);
        assert_eq!(p.len(), 3);
        assert_eq!(p[0]["cpu_percent"], json!({"avg": 5.0, "max": 9.0}));
        assert_eq!(p[1]["elapsed_seconds"], 3.0);
        assert_eq!(p[2]["cpu_percent"], 5.0);
        assert!(p[0].get("memory_mib").is_none());
    }

    #[test]
    fn saves_under_a_new_name_every_time() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("GlassTask");
        let mut r = recorded(&[Some(10.0)]);
        r.target.name = "../My Game.exe".into();
        let first = r.save(&folder, true, &[]).unwrap();
        let second = r.save(&folder, true, &[]).unwrap();
        assert_eq!((first.len(), second.len()), (2, 2));
        assert_ne!(first, second);
        for f in first.iter().chain(&second) {
            assert_eq!(f.parent(), Some(folder.as_path()), "stays in its folder");
            let name = f.file_name().unwrap().to_str().unwrap();
            assert!(
                name.starts_with("glasstask-measurement-my-game-20"),
                "{name}"
            );
        }
    }

    #[test]
    fn finds_the_program_by_name_part_of_it_or_pid() {
        let list = [
            process(1, "Game.exe", 0.0),
            process(2, "game-launcher.exe", 0.0),
            process(3, "editor", 0.0),
            process(4, "game.exe", 0.0),
        ];
        let find = |args: Value| Target::find(&args, &list);
        // The exact name wins over the launcher's.
        assert_eq!(find(json!({"program": "game"})).unwrap().name, "Game.exe");
        assert_eq!(find(json!({"program": "EDIT"})).unwrap().name, "editor");
        let t = find(json!({"pid": 4})).unwrap();
        assert!(t.matches(&list[3]) && !t.matches(&list[0]));
        let e = find(json!({"program": "gam"})).unwrap_err();
        assert!(e.contains("Game.exe, game-launcher.exe"), "{e}");
        assert!(find(json!({"program": "nope"}))
            .unwrap_err()
            .contains("Start it first"));
        assert!(find(json!({"pid": 99})).is_err());
        assert!(find(json!({})).is_err());
    }

    #[test]
    fn samples_stay_on_the_grid_and_skip_what_was_missed() {
        let ms = Duration::from_millis;
        assert_eq!(next_due(ms(1000), ms(1030), ms(1000)), ms(2000));
        assert_eq!(next_due(ms(1000), ms(2000), ms(1000)), ms(2000));
        assert_eq!(next_due(ms(1000), ms(4300), ms(1000)), ms(5000));
    }

    #[test]
    fn metric_names_are_unique() {
        let mut names: Vec<_> = columns().map(|c| c.0).collect();
        names.sort_unstable();
        let all = names.len();
        names.dedup();
        assert_eq!(names.len(), all);
    }

    fn me() -> Value {
        json!({"pid": std::process::id(), "interval_seconds": 0.5})
    }

    fn no_notes(_: u64, _: u64) -> Vec<StoredEvent> {
        Vec::new()
    }

    /// Until the first sample is in, however slow this machine is.
    fn wait_for_a_sample(m: &Measurements) {
        while lock(&m.running.as_ref().unwrap().recording)
            .samples
            .is_empty()
        {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn measures_this_process_from_start_to_export() {
        let dir = tempfile::tempdir().unwrap();
        let sampler = Arc::new(Mutex::new(Sampler::default()));
        let mut m = Measurements::new(Arc::new(|| true), Some(dir.path().to_path_buf()));
        assert!(m.stop(no_notes).is_err());
        assert!(m.result(&json!({}), no_notes).is_err());

        m.start(&me(), &sampler).unwrap();
        let e = m.start(&me(), &sampler).unwrap_err();
        assert!(e.contains("still running"), "{e}");
        wait_for_a_sample(&m);
        let r = m.result(&json!({"points": 10}), no_notes).unwrap();
        assert_eq!(r["state"], "running");
        assert!(!r["points"].as_array().unwrap().is_empty());

        let s = m.stop(no_notes).unwrap();
        assert_eq!(
            (&s["state"], &s["ended_because"]),
            (&json!("finished"), &json!("stopped"))
        );
        assert!(s["samples"].as_u64().unwrap() >= 1, "{s}");
        assert!(
            s["values"]["memory_mib"]["avg"].as_f64().unwrap() > 0.0,
            "{s}"
        );
        assert!(m.stop(no_notes).is_err(), "stopped once");

        let e = m.export(&json!({"format": "json"}), no_notes).unwrap();
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(e["files"][0].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            v["rows"].as_array().unwrap().len(),
            s["samples"].as_u64().unwrap() as usize
        );
        assert!(m.export(&json!({"format": "xml"}), no_notes).is_err());

        // Already delivered: closing saves nothing more.
        m.close(true, no_notes);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn closing_saves_a_running_measurement_if_exports_are_allowed() {
        for (save, files) in [(false, 0), (true, 1)] {
            let dir = tempfile::tempdir().unwrap();
            let sampler = Arc::new(Mutex::new(Sampler::default()));
            let mut m = Measurements::new(Arc::new(|| true), Some(dir.path().to_path_buf()));
            m.start(&me(), &sampler).unwrap();
            wait_for_a_sample(&m);
            m.close(save, no_notes);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), files);
        }
    }
}
