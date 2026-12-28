import 'dart:typed_data';

import 'package:a_better_taskmanager/l10n/generated/app_localizations.dart';
import 'package:a_better_taskmanager/src/rust/api/monitor.dart';
import 'package:a_better_taskmanager/src/ui/chart_colors.dart';
import 'package:material_ui/material_ui.dart';

ProcessSample process(
  int pid,
  String name, {
  double cpu = 0,
  int memory = 0,
  int read = 0,
  int write = 0,
  double? gpu,
  String? exe,
  int? parent,
  int start = 0,
  int? swap,
  int? down,
  int? up,
  int? vram,
  int? sharedVram,
  double? thread,
}) => ProcessSample(
  pid: pid,
  parentPid: parent,
  name: name,
  exePath: exe,
  cpuPercent: cpu,
  memoryBytes: memory,
  diskReadBytesPerSec: read,
  diskWriteBytesPerSec: write,
  gpuPercent: gpu,
  startTimeS: start,
  swapBytes: swap,
  netReceivedBytesPerSec: down ?? (up == null ? null : 0),
  netSentBytesPerSec: up ?? (down == null ? null : 0),
  gpuDedicatedBytes: vram,
  gpuSharedBytes: sharedVram ?? (vram == null ? null : 0),
  busiestThreadPercent: thread,
);

SystemSample sample({
  required int t,
  double cpu = 42,
  int used = 4 << 30,
  List<ProcessSample>? processes,
  PagingSample? paging,
  List<DriveSample>? drives,
  List<NetworkSample>? networks,
  List<GpuSample>? gpus,
  SensorsSample? sensors,
  FramesSample? frames,
  int swapUsed = 0,
  int swapTotal = 0,
  List<double> cores = const [10, 90],
  bool processDiskAllIo = false,
}) => SystemSample(
  timestampMs: t,
  cpuTotal: cpu,
  cpuPerCore: Float32List.fromList(cores),
  memoryUsedBytes: used,
  memoryTotalBytes: 16 << 30,
  swapUsedBytes: swapUsed,
  swapTotalBytes: swapTotal,
  processCount: processes?.length ?? 123,
  processes: processes,
  paging: paging,
  drives: drives,
  networks: networks,
  gpus: gpus,
  sensors: sensors,
  frames: frames,
  processDiskAllIo: processDiskAllIo,
);

/// A program that drew steadily, by default at 90 fps.
ProgramFrames programFrames(
  String name, {
  int pid = 7,
  double fps = 90,
  double? longest = 12,
}) => ProgramFrames(
  pid: pid,
  name: name,
  fps: fps,
  longestMs: longest,
  averageFps: 88.4,
  low1PercentFps: 41.2,
  spanLongestMs: 184.3,
  spanS: 60,
);

GpuSample gpu(
  String name, {
  Map<GpuEngineType, double> engines = const {},
  int? vramUsed,
  int? vramTotal,
  int? sharedUsed,
  int? sharedTotal,
  double? hotspot,
  int? clockMhz,
  int? memoryClockMhz,
  double? watts,
  bool powerOfBoard = false,
}) => GpuSample(
  id: name,
  name: name,
  engines: [
    for (final MapEntry(:key, :value) in engines.entries)
      GpuEngineSample(engine: key, percent: value),
  ],
  dedicatedUsedBytes: vramUsed,
  dedicatedTotalBytes: vramTotal,
  sharedUsedBytes: sharedUsed,
  sharedTotalBytes: sharedTotal,
  hotspotCelsius: hotspot,
  clockMhz: clockMhz,
  memoryClockMhz: memoryClockMhz,
  powerWatts: watts,
  powerOfBoard: powerOfBoard,
);

TemperatureSample temperature(
  String chip,
  double celsius, {
  SensorPlace place = SensorPlace.cpu,
  String label = '',
  String? model,
  double? high,
  double? critical,
}) => TemperatureSample(
  chip: chip,
  model: model,
  place: place,
  label: label,
  celsius: celsius,
  highCelsius: high,
  criticalCelsius: critical,
);

/// A laptop's sensors: CPU and drive temperatures, one fan, the clock of
/// four cores and a battery on its way down.
SensorsSample laptopSensors({
  double cpu = 61,
  bool fans = true,
  bool battery = true,
}) => SensorsSample(
  temperatures: [
    temperature('coretemp', cpu - 7, label: 'Package id 0', high: 100),
    temperature('coretemp', cpu - 9, label: 'Core 0'),
    temperature('coretemp', cpu, label: 'Core 1'),
    temperature(
      'nvme',
      41.85,
      place: SensorPlace.drive,
      label: 'Composite',
      model: 'Samsung SSD 980 PRO 1TB',
    ),
  ],
  fans: [if (fans) FanSample(id: 'thinkpad:1', label: '', rpm: 2450)],
  cpuClock: CpuClockSample(
    perCoreMhz: Uint32List.fromList([800, 4700, 3200, 2400]),
    maxMhz: 4900,
  ),
  batteries: [
    if (battery)
      BatterySample(
        id: 'BAT0',
        model: null,
        chargePercent: 84,
        state: BatteryChargeState.discharging,
        powerWatts: 7.25,
        healthPercent: 80,
      ),
  ],
  onAcPower: battery ? false : null,
);

DriveSample drive(
  String name, {
  double active = 0,
  int read = 0,
  int write = 0,
  String? model,
}) => DriveSample(
  name: name,
  model: model,
  activePercent: active,
  readBytesPerSec: read,
  writeBytesPerSec: write,
);

NetworkSample adapter(
  String name, {
  int down = 0,
  int up = 0,
  bool isVirtual = false,
}) => NetworkSample(
  name: name,
  isVirtual: isVirtual,
  receivedBytesPerSec: down,
  sentBytesPerSec: up,
);

PagingSample paging({
  int? pageIn = 0,
  int? pageOut = 0,
  int? commitUsed,
  int? commitLimit,
}) => PagingSample(
  pageInBytesPerSec: pageIn,
  pageOutBytesPerSec: pageOut,
  commitUsedBytes: commitUsed,
  commitLimitBytes: commitLimit,
);

Widget localizedApp(Widget home, {Locale locale = const Locale('en')}) =>
    MaterialApp(
      locale: locale,
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      theme: ThemeData(extensions: const [ChartColors.light]),
      home: home,
    );
