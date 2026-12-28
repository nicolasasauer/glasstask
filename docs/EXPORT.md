# Export

GlassTask exports your data as **CSV** or **JSON** – always, without Pro (see the business model principles in
[CONCEPT.md](CONCEPT.md), section 6.2: *the data belongs to the user*). Open the export with the download button in
the process list.

Three tables can be exported:

| Content | What it is | Default file name |
|---|---|---|
| **Process list (now)** | Every running process at the moment of the export, in the list's sort order. Optionally only the processes the current search shows. | `glasstask-processes-2026-12-10_1432.csv` |
| **System history** | System totals over a time range (last 15 minutes … 7 days, or everything recorded): CPU, memory, swap, paging, disk, network, GPU – each as the average and the peak of a span. | `glasstask-system-history-2026-12-10_1332-1432.csv` |
| **Process history** | The processes stored for every recorded moment of a time range. | `glasstask-process-history-2026-12-03_1432-2026-12-10_1432.json` |

File names use local time; the times *inside* the files are UTC (a [measurement](#measurement-of-one-program) has
local times with their offset).

## Formats

- **CSV** ([RFC 4180](https://www.rfc-editor.org/rfc/rfc4180)): UTF-8, comma-separated, one header row, CRLF line
  ends, `.` as the decimal separator (whatever the language of the app), empty cells for unknown values. Text that
  contains a comma, a quote or a line break is quoted; text starting with `=`, `+`, `-` or `@` is quoted as well.
  Every column name carries its unit (`memory_bytes`, `cpu_percent`, `disk_read_bytes_per_sec`).
  Spreadsheets set to a German locale may expect `;` – use the import dialog ("Text/CSV", delimiter: comma).
- **JSON**: one object:

  ```json
  {
    "format": "glasstask-export",
    "version": 1,
    "kind": "system_history",
    "exported_at_utc": "2026-12-10T14:32:05Z",
    "from_utc": "2026-12-10T13:32:05Z", "to_utc": "2026-12-10T14:32:05Z",
    "from_ms": 1796909525000, "to_ms": 1796913125000,
    "columns": [{"name": "time_utc", "description": "Start of the span, ISO 8601 in UTC"}, …],
    "rows": [{"time_utc": "2026-12-10T13:32:05Z", "timestamp_ms": 1796909525000, "cpu_avg_percent": 12.5, …}, …]
  }
  ```

  `kind` is `processes`, `system_history` or `process_history`; the range fields exist for the histories only.
  Files written before the rename to GlassTask say `afterlag-export`; the layout is the same.
  Unknown values are `null`. `columns` repeats the descriptions below, so a file explains itself.

Fractions (percentages) have at most two decimals; byte counts and rates are whole numbers.

## Columns

### Process list (`processes`)

| Column | Meaning |
|---|---|
| `pid` | Process ID |
| `parent_pid` | Process ID of the parent process; empty if none |
| `name` | Process name |
| `cpu_percent` | Share of the **whole machine's** CPU capacity, 0–100 (not percent of one core, unlike `top`) |
| `memory_bytes` | Memory in RAM: the private working set on Windows (as Task Manager shows it; shared pages are not counted), the resident memory on Linux |
| `disk_read_bytes_per_sec` | Bytes read per second (on Windows all I/O of the process: files, network, devices) |
| `disk_write_bytes_per_sec` | Bytes written per second (same caveat) |
| `gpu_percent` | GPU usage, 0–100; empty where the system doesn't report it per process |
| `not_in_ram_bytes` | Memory not in RAM: in swap (Linux, exact), or private memory outside the working set (Windows, an upper bound: paged out, compressed, or never touched); empty if unknown |
| `started_utc` | When the process started, ISO 8601 in UTC |
| `executable` | Full path of the program file; empty if it can't be read (other users' processes) |
| `gpu_dedicated_bytes` | Graphics memory on the card (VRAM); empty where not reported. On Windows at most what is in use on the card, as Windows can count too much for a process |
| `gpu_shared_bytes` | Main memory the GPU uses for the process; empty where not reported |
| `busiest_thread_percent` | Load of the process's busiest thread in percent of **one** logical processor, 0–100. Near 100, that thread holds the program back even where `cpu_percent` is low; empty if unknown (macOS; on Linux also processes that use next to no CPU) |

### System history (`system_history`)

One row per span. Where the full-resolution history is still kept, a span is one second (longer ranges are split
into at most 86,400 spans); before that, the history only holds one-minute summaries, so spans are at least a
minute. Averages and peaks are over the samples of the span.

| Column | Meaning |
|---|---|
| `time_utc` | Start of the span, ISO 8601 in UTC |
| `timestamp_ms` | Start of the span, milliseconds since 1970-01-01 UTC |
| `cpu_avg_percent`, `cpu_max_percent` | CPU usage of the whole machine, 0–100 |
| `memory_used_avg_bytes`, `memory_used_max_bytes` | Memory in use |
| `memory_total_bytes` | Installed memory |
| `swap_used_max_bytes` | Most swap / page file in use |
| `page_out_avg_bytes_per_sec`, `page_out_max_bytes_per_sec` | Memory written to swap / the page file (the "swapping right now" signal) |
| `disk_active_avg_percent`, `disk_active_max_percent` | Active time of the busiest drive, 0–100 |
| `disk_avg_bytes_per_sec`, `disk_max_bytes_per_sec` | Read + write over all drives |
| `network_avg_bytes_per_sec`, `network_max_bytes_per_sec` | Received + sent over all physical network adapters (traffic through a virtual one, such as WSL's, passes a physical one too) |
| `gpu_avg_percent`, `gpu_max_percent` | Usage of the busiest GPU, 0–100 |

Values the computer doesn't provide (e.g. paging on some systems, GPU without a supported driver) are empty.

### Process history (`process_history`)

One row per process and recorded moment. To keep the history small, GlassTask stores only the **busiest processes**
of each moment (the top ones by CPU, memory, disk, GPU, graphics memory, network and memory not in RAM), not every process.

| Column | Meaning |
|---|---|
| `time_utc` | The moment (or the start of the minute), ISO 8601 in UTC |
| `timestamp_ms` | The same, milliseconds since 1970-01-01 UTC |
| `minute_summary` | `true`: a one-minute summary from the downsampled history (average CPU, disk and busiest thread; highest memory, GPU, graphics memory and not-in-RAM); `false`: one moment |
| `pid` | Process ID |
| `name` | Process name |
| `cpu_percent` | Share of the whole machine's CPU capacity, 0–100 |
| `memory_bytes` | Memory in RAM |
| `disk_bytes_per_sec` | Bytes read + written per second |
| `gpu_percent` | GPU usage, 0–100; empty where not reported |
| `not_in_ram_bytes` | Memory not in RAM; empty if unknown |
| `gpu_dedicated_bytes` | Graphics memory on the card (VRAM); empty where not reported. On Windows at most what is in use on the card, as Windows can count too much for a process |
| `gpu_shared_bytes` | Main memory the GPU uses for the process; empty where not reported |
| `busiest_thread_percent` | Load of the process's busiest thread in percent of **one** logical processor, 0–100. Near 100, that thread holds the program back even where `cpu_percent` is low; empty if unknown (macOS; on Linux also processes that use next to no CPU) |

With the background service installed, the history it recorded while the app was closed is included.

## Chart data

Every chart on the overview has a download button at the right of its title. It saves what the chart shows for the
span in view – the selected time range, or the part zoomed into or paused at – as a `chart` table:

- one row per moment any line of the chart has a value at, oldest first;
- `time_utc` (ISO 8601 in UTC, with milliseconds where samples come several times a second) and `timestamp_ms`;
- then one column per line, the unit in its name: the chart's total (`cpu_percent`, `disk_bytes_per_sec`, …), each
  device of a chart with a line per device (`drive_active_percent [C:]`, `adapter_received_bytes_per_sec [Ethernet]`,
  `gpu_engine_percent [<GPU> compute]`, `temperature_celsius [k10temp]`, `longest_frame_milliseconds [game.exe]`, …) and each app of a stacked chart
  (`app_cpu_percent [chrome]`, `app_memory_bytes [Code]`, … and `[other apps]` for the rest).

A cell is empty where that line has no value at that moment: process lists come about once a second, the system
totals several times a second. In a stored span (1 h, 24 h, 7 days) each line has an average and a peak column
(`cpu_avg_percent`, `cpu_max_percent`), read again from the history at full resolution rather than the chart's
roughly one point per pixel. The JSON file says which chart in `"chart"`. Default file name:
`glasstask-chart-disk-active-2026-12-10_1427-1432.csv`.

## Everything stored

*Settings → History → Export all stored data…* writes everything the history holds, from the oldest recorded moment
until now, into a folder: the system history and the process history (as above, range "everything recorded"), and two
more tables.

### Device history (`device_history`)

One row per device and span, oldest first.

| Column | Meaning |
|---|---|
| `time_utc`, `timestamp_ms` | Start of the span |
| `kind` | `drive_active`, `network` (older history: received + sent), `network_received`, `network_sent`, `gpu_engine`, `temperature`, `fan`, `cpu_clock`, `battery_charge`, `battery_power`, or per program (Windows) `frame_rate`, `longest_frame` and `slow_frames` (the mean of the slowest 1 % of the frames of the last minute; 1000 divided by it is the 1 % low) |
| `device` | The drive, adapter, GPU and engine, sensor chip, fan, battery or program |
| `label` | A drive's model or a GPU's name; empty if unknown |
| `avg`, `max` | Average and highest value in the span, in `unit` |
| `unit` | `percent`, `bytes_per_sec`, `celsius`, `rpm`, `mhz`, `watts`, `frames_per_sec` or `milliseconds` |

### Events (`events`)

One row per event of the timeline: `time_utc`, `timestamp_ms`, `kind` (e.g. `cpuSpike`, `diskBusy`, `swapGrew`,
`bigFile`, `note`), `process`, `pid`, `percent` (CPU of a spike, active time of a busy drive), `drive`, `bytes` (swap growth,
file or folder size), `process_bytes` (the process's share of a swap growth), `path` and
`text` (what you or an assistant wrote in a note; empty for a moment marked without text).

## Measurement of one program

An AI assistant can measure one program – a game, a build – with the commands `measurement_start`,
`measurement_stop` and `measurement_export` of the MCP server. The export needs the access level *Read and write* and goes to the folder `GlassTask` in your
documents, always as a new file: `glasstask-measurement-game-2026-12-28_1304-1310.csv`.

One row per sample (every second by default, 0.5 to 60 seconds):

| Column | Meaning |
|---|---|
| `time` | When it was measured: **local time with its offset from UTC**, `2026-12-28T13:04:06.123+01:00` |
| `timestamp_ms` | The same, milliseconds since 1970-01-01 UTC |
| `elapsed_seconds` | Seconds since the measurement started |
| `processes` | How many processes the program had; 0 while it wasn't running |
| `cpu_percent` | CPU use of the program: share of the whole machine, 0–100 |
| `busiest_thread_percent` | Load of the program's busiest thread in percent of **one** logical processor, 0–100 |
| `memory_mib` | Memory of the program in RAM |
| `gpu_percent` | GPU use of the program (its busiest engine), 0–100 |
| `gpu_dedicated_mib`, `gpu_shared_mib` | Graphics memory of the program: on the card (VRAM), and main memory the GPU uses |
| `fps` | Frames per second of the program (Windows, with administrator rights or the background service) |
| `longest_frame_ms` | The longest frame since the sample before: a stutter is a peak |
| `fps_1_percent_low` | Rate of the slowest 1 % of the frames over the minute before the sample; its minimum in the summary is the worst minute |
| `disk_read_kib_per_s`, `disk_write_kib_per_s` | What the program read and wrote (on Windows without administrator rights or the background service: all its I/O) |
| `network_received_kib_per_s`, `network_sent_kib_per_s` | Network traffic of the program |
| `system_cpu_percent`, `system_memory_used_mib` | CPU and memory in use on the whole computer |
| `system_gpu_percent`, `system_video_memory_used_mib` | Use of the busiest GPU; graphics memory in use on the GPU with the most of it |
| `system_gpu_temperature_celsius`, `system_gpu_hotspot_celsius` | Temperature of the GPU with the most graphics memory, and of its hottest spot |
| `system_gpu_clock_mhz`, `system_gpu_memory_clock_mhz` | Clock of that GPU and of its memory |
| `system_gpu_power_watts` | Power draw of that card; of its chip alone where the card's isn't known |
| `system_gpu_fan_rpm` | Fan speed of that card; 0 for a fan that stands still |
| `system_disk_active_percent` | Active time of the busiest drive, 0–100 |
| `system_page_out_kib_per_s` | Memory written to swap / the page file |
| `measuring_cpu_percent` | CPU the measurement itself used |

The program's values are the sum over all its processes (the busiest thread: the highest; frames: the process that
draws the fastest) and empty while it isn't running. A value the computer doesn't report is empty (`null` in JSON),
never 0.

Windows reports frames about 3.5 seconds late. They are entered at the sample they happened in, so a stutter stands
beside the CPU and GPU values of its own moment; the last samples of a measurement have none. In the first minute,
`fps_1_percent_low` also covers frames from before the start. Without administrator rights the background service
measures the frames, one second at a time: with a longer interval, stutters in between are missed.

The summary has the average, minimum, maximum (and when it was first reached) and 95th percentile of each value –
the smallest measured value that at least 95 % of the samples don't exceed. With CSV it is a second file,
`…-summary.csv`; the JSON file (`"kind": "measurement"`) has it in `summary`, with the time zone, what was
`not_available` and the notes set in the history meanwhile.

## Implementation

The tables and both formats are written by the Rust core (`crates/tm-core/src/export.rs`, with unit tests); the
column descriptions above and in the JSON `columns` come from the same place. The Flutter side
(`app/lib/src/ui/export_dialog.dart`) only asks what to export and where to save it.

The chart tables, the device history and the events are written by the app (`app/lib/src/model/table_export.dart`)
in exactly the core's layout: same CSV rules, same JSON fields, same number format.

Measurements are written by the MCP server (`crates/tm-mcp/src/measurement.rs`). What they record is the list
`METRICS` there: a new value is one entry, and appears in the samples, the summary and both formats.
