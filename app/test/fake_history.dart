import 'package:a_better_taskmanager/src/model/events.dart';
import 'package:a_better_taskmanager/src/model/history.dart';
import 'package:a_better_taskmanager/src/rust/api/history.dart';

/// A history in memory. Estimates 6 MB per hour of full detail and 2 MB per
/// day of summaries.
class FakeHistory implements HistoryService {
  HistoryRetention? retention;
  int size = 3 << 20;
  int clears = 0;

  /// Events handed over for storage.
  final recorded = <MonitorEvent>[];

  /// What the queries return.
  List<HistoryPointSample> stored = [];
  List<HistoryProcess> storedProcesses = [];
  List<HistoryDeviceSeries> storedDevices = [];

  /// Per metric (CPU, memory, disk, GPU); empty for none.
  List<HistoryAppPoints> storedApps = [];
  List<MonitorEvent> storedEvents = [];

  /// The queries made, as `(fromMs, toMs)`.
  final queries = <(int, int)>[];
  final processQueries = <int>[];

  @override
  String? error;

  @override
  String? directory;

  @override
  int estimateBytes(HistoryRetention r) =>
      (r.full.inMinutes * (6 << 20) / 60 + r.downsampled.inDays * (2 << 20))
          .round();

  @override
  Future<int?> sizeBytes() async => size;

  @override
  void setRetention(HistoryRetention r) => retention = r;

  @override
  Future<void> clear() async {
    clears++;
    size = 0;
  }

  @override
  void recordEvents(List<MonitorEvent> e) => recorded.addAll(e);

  @override
  Future<List<HistoryDeviceSeries>> devices(
    int fromMs,
    int toMs,
    int maxPoints,
  ) async => storedDevices;

  @override
  Future<List<HistoryAppPoints>> appPoints(
    int fromMs,
    int toMs,
    int maxPoints, {
    int limit = 12,
  }) async => storedApps;

  @override
  Future<List<HistoryPointSample>> points(
    int fromMs,
    int toMs,
    int maxPoints,
  ) async {
    queries.add((fromMs, toMs));
    return [
      for (final p in stored)
        if (p.timestampMs >= fromMs && p.timestampMs <= toMs) p,
    ];
  }

  @override
  Future<List<HistoryProcess>> processesAt(
    int timestampMs,
    Duration tolerance,
  ) async {
    processQueries.add(timestampMs);
    return storedProcesses;
  }

  @override
  Future<List<MonitorEvent>> events(int fromMs, int toMs) async => [
    for (final e in storedEvents)
      if (e.timestampMs >= fromMs && e.timestampMs <= toMs) e,
  ];

  /// Added by someone else, until taken.
  List<MonitorEvent> foreignNotes = [];

  @override
  Future<MonitorEvent> addNote(int timestampMs, String text) async {
    if (error case final e?) throw StateError(e);
    final note = MonitorEvent(
      timestampMs,
      EventKind.note,
      text: text.isEmpty ? null : text,
    );
    storedEvents = [...storedEvents, note];
    return note;
  }

  bool _hasNote(int ms) =>
      storedEvents.any((e) => e.kind == EventKind.note && e.timestampMs == ms);

  @override
  Future<bool> setNote(int timestampMs, String text) async {
    if (!await deleteNote(timestampMs)) return false;
    await addNote(timestampMs, text);
    return true;
  }

  @override
  Future<bool> deleteNote(int timestampMs) async {
    if (!_hasNote(timestampMs)) return false;
    storedEvents = [
      for (final e in storedEvents)
        if (e.kind != EventKind.note || e.timestampMs != timestampMs) e,
    ];
    return true;
  }

  @override
  Future<List<MonitorEvent>> takeNotes() async {
    final taken = foreignNotes;
    foreignNotes = [];
    storedEvents = [...storedEvents, ...taken];
    return taken;
  }

  @override
  Future<int?> oldestMs() async =>
      stored.isEmpty ? null : stored.first.timestampMs;
}

/// A stored span with the given CPU average and peak.
HistoryPointSample historyPoint(
  int timestampMs, {
  double cpu = 10,
  double? cpuMax,
  int memoryUsed = 4 << 30,
  int memoryTotal = 16 << 30,
  int? disk,
  int? net,
  double? gpu,
  int swapUsed = 0,
}) => HistoryPointSample(
  timestampMs: timestampMs,
  cpuAvg: cpu,
  cpuMax: cpuMax ?? cpu,
  memoryUsedAvg: memoryUsed,
  memoryUsedMax: memoryUsed,
  memoryTotal: memoryTotal,
  swapUsedMax: swapUsed,
  pageOutAvg: 0,
  pageOutMax: 0,
  diskActiveAvg: 5,
  diskActiveMax: 10,
  diskAvg: disk ?? 1000,
  diskMax: disk ?? 1000,
  netAvg: net ?? 100,
  netMax: net ?? 100,
  gpuAvg: gpu,
  gpuMax: gpu,
);
