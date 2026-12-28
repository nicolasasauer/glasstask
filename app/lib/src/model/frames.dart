import 'dart:math' as math;

import 'package:flutter/foundation.dart';

import '../rust/api/monitor.dart';
import 'devices.dart';
import 'monitor_controller.dart' show ChartPoint;
import 'own_process.dart';

/// How fluently the programs drew at one moment.
@immutable
class FramePoint {
  const FramePoint(this.timestampMs, this.programs);

  final int timestampMs;
  final List<ProgramFrames> programs;

  /// The longest frame of any program, in milliseconds; `null` if none
  /// ended a frame.
  double? get longestMs {
    double? longest;
    for (final p in programs) {
      final ms = p.longestMs;
      if (ms != null) longest = math.max(longest ?? 0, ms);
    }
    return longest;
  }
}

/// The programs of [reading] without this app itself, by name, so they keep
/// their place while their frame rates change.
List<ProgramFrames> programsOf(FramesSample reading) =>
    [
      for (final p in reading.programs)
        if (!isOwnProcess(p.name, processId: p.pid)) p,
    ]..sort((a, b) {
      final byName = a.name.toLowerCase().compareTo(b.name.toLowerCase());
      return byName != 0 ? byName : a.pid.compareTo(b.pid);
    });

/// The last of [points] (oldest first) not after [ms], if any.
ChartPoint? lastBefore(List<ChartPoint> points, int ms) {
  for (final p in points.reversed) {
    if (p.timestampMs <= ms) return p;
  }
  return null;
}

/// Each program's longest frame per reading: of several processes with one
/// name, the longest.
List<DeviceSeries> longestFrames(List<FramePoint> points) =>
    splitByDevice(points, (p) => p.timestampMs, (p) {
      final byName = <String, double>{};
      for (final f in p.programs) {
        final ms = f.longestMs;
        if (ms != null) byName[f.name] = math.max(byName[f.name] ?? 0, ms);
      }
      return [for (final e in byName.entries) (e.key, e.value)];
    });
