import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/app_localizations.dart';
import '../rust/api/monitor.dart';
import '../util/format.dart';
import 'app_theme.dart';
import 'design.dart';

/// An app's graphics memory: its processes added up.
@immutable
class AppGpuMemory {
  const AppGpuMemory(this.name, this.dedicated, this.shared, this.processes);

  final String name;

  /// Bytes on the card and in main memory.
  final int dedicated;
  final int shared;

  /// How many of the app's processes use graphics memory.
  final int processes;
}

/// The [count] apps with the most graphics memory in [processes], most
/// first; programs of the same name (compared without case) are one app.
List<AppGpuMemory> topGpuMemory(
  Iterable<ProcessSample> processes, {
  int count = 5,
}) {
  final apps = <String, AppGpuMemory>{};
  for (final p in processes) {
    final dedicated = p.gpuDedicatedBytes ?? 0;
    final shared = p.gpuSharedBytes ?? 0;
    if (dedicated + shared == 0) continue;
    apps.update(
      p.name.toLowerCase(),
      (a) => AppGpuMemory(
        a.name,
        a.dedicated + dedicated,
        a.shared + shared,
        a.processes + 1,
      ),
      ifAbsent: () => AppGpuMemory(p.name, dedicated, shared, 1),
    );
  }
  final sorted = apps.values.toList()
    ..sort(
      (a, b) => (b.dedicated + b.shared).compareTo(a.dedicated + a.shared),
    );
  return sorted.take(count).toList();
}

/// Which apps use the graphics memory, on the GPU page.
class GpuMemoryCard extends StatelessWidget {
  const GpuMemoryCard({
    super.key,
    required this.processes,
    required this.gpus,
    required this.color,
  });

  final List<ProcessSample> processes;
  final List<GpuSample> gpus;
  final Color color;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final locale = Localizations.localeOf(context).toLanguageTag();
    final theme = Theme.of(context);
    final text = theme.textTheme;
    final muted = text.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    final apps = topGpuMemory(processes);
    // Bars show the share of the memory on all cards; without that figure,
    // of the app with the most.
    final onCards = gpus.fold(
      0,
      (sum, g) => sum + (g.dedicatedTotalBytes ?? 0),
    );
    final full = onCards > 0
        ? onCards
        : apps.fold(1, (most, a) => math.max(most, a.dedicated));
    return Card(
      key: const Key('gpu-memory-by-app'),
      child: Padding(
        padding: const EdgeInsets.all(Space.md),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Tooltip(
              message: l10n.gpuMemoryHint,
              constraints: const BoxConstraints(maxWidth: 320),
              child: Text(l10n.gpuMemoryByApp, style: text.titleSmall),
            ),
            if (apps.isEmpty) ...[
              const SizedBox(height: Space.sm),
              Text(l10n.gpuMemoryNone, style: muted),
            ],
            // As wide as the graphics cards' figures above, so name and
            // value stay in one glance on wide windows.
            for (final a in apps)
              ConstrainedBox(
                key: Key('gpu-memory-${a.name}'),
                constraints: const BoxConstraints(maxWidth: 482),
                child: Padding(
                  padding: const EdgeInsets.only(top: Space.sm),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        a.processes == 1
                            ? a.name
                            : l10n.appGroupLabel(a.name, a.processes),
                        style: text.bodyMedium,
                        overflow: TextOverflow.ellipsis,
                      ),
                      const SizedBox(height: Space.xxs),
                      ClipRRect(
                        borderRadius: Radii.small,
                        child: LinearProgressIndicator(
                          value: (a.dedicated / full).clamp(0.0, 1.0),
                          minHeight: 6,
                          color: color,
                        ),
                      ),
                      const SizedBox(height: Space.xxs),
                      // Below the bar, so a long name keeps its room.
                      Text(
                        l10n.gpuMemorySplit(
                          formatBytes(a.dedicated, locale),
                          formatBytes(a.shared, locale),
                        ),
                        style: numberStyle(muted),
                      ),
                    ],
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}
