import 'package:a_better_taskmanager/src/model/process_arrangement.dart';
import 'package:a_better_taskmanager/src/model/process_history.dart';
import 'package:a_better_taskmanager/src/ui/gpu_memory_card.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'helpers.dart';

const _mb = 1 << 20;

void main() {
  test('adds up graphics memory per app, most first', () {
    final top = topGpuMemory([
      process(1, 'browser.exe', vram: 100 * _mb),
      process(2, 'game.exe', vram: 3000 * _mb, sharedVram: 500 * _mb),
      process(3, 'Browser.exe', vram: 200 * _mb, sharedVram: 10 * _mb),
      process(4, 'idle.exe', vram: 0),
      process(5, 'unknown.exe'),
    ]);
    expect([for (final a in top) a.name], ['game.exe', 'browser.exe']);
    expect(top[1].dedicated, 300 * _mb);
    expect(top[1].shared, 10 * _mb);
    expect(top[1].processes, 2);
    expect(topGpuMemory([], count: 3), isEmpty);
  });

  test('sorts and groups the process list by graphics memory', () {
    final processes = [
      process(1, 'a', exe: '/a', vram: 1),
      process(2, 'a', exe: '/a', vram: 4, sharedVram: 2),
      process(3, 'b', exe: '/b', vram: 3),
      process(4, 'c', exe: '/c'),
    ];
    final rows = buildProcessRows(
      processes,
      view: ProcessView.apps,
      sortKey: ProcessSortKey.gpuMemory,
    );
    expect([for (final r in rows) r.gpuDedicatedBytes], [5, 3, null]);
    expect(rows.first.gpuSharedBytes, 2);
  });

  test('keeps graphics memory in the history', () {
    final history = ProcessHistory(retention: const Duration(minutes: 1));
    history.add(1000, [process(1, 'game')]);
    expect(history.knowsGpuMemory, isFalse);
    history.add(2000, [process(1, 'game', vram: 6000 * _mb, sharedVram: 7)]);
    expect(history.knowsGpuMemory, isTrue);
    expect(history.seriesOf(1, ProcessMetric.gpuDedicated).last, (
      2000,
      6000.0 * _mb,
    ));
    expect(history.seriesOf(1, ProcessMetric.gpuShared).last, (2000, 7.0));
  });

  testWidgets('the card names the apps or says there are none', (tester) async {
    Future<void> pump(List<int> vram) => tester.pumpWidget(
      localizedApp(
        Scaffold(
          body: GpuMemoryCard(
            processes: [
              for (final (i, v) in vram.indexed)
                process(i + 1, 'game.exe', vram: v),
            ],
            gpus: const [],
            color: Colors.green,
          ),
        ),
      ),
    );
    await pump([1024 * _mb, 1024 * _mb]);
    expect(find.text('game.exe (2)'), findsOneWidget);
    expect(find.textContaining('On the card 2'), findsOneWidget);
    await pump([]);
    expect(find.text('No app uses graphics memory right now.'), findsOneWidget);
  });
}
