// Renders where graphics memory per app shows: the GPU page, the process
// list and the comparison, in English and German, light and dark, wide and
// narrow.
//
//   cd app && flutter test tool/gpu_memory_screenshots_test.dart --update-goldens
//
// The pictures land in app/build/design-review/<tag>/gpu-memory/ (tag as in
// design_review_test.dart). Needs the Rust core (`cargo build -p tm_bridge`).

import 'dart:io';

import 'package:a_better_taskmanager/src/model/app_settings.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'demo.dart';

final _tag = Platform.environment['DESIGN_REVIEW_TAG'] ?? 'current';

Future<void> _snap(String name) => expectLater(
  find.byType(MaterialApp),
  matchesGoldenFile('../build/design-review/$_tag/gpu-memory/$name.png'),
);

void main() {
  const wide = Size(1440, 900);
  const narrow = Size(420, 900);
  for (final (name, lang, brightness, size) in [
    ('en-light-wide', 'en', Brightness.light, wide),
    ('de-dark-wide', 'de', Brightness.dark, wide),
    ('de-dark-narrow', 'de', Brightness.dark, narrow),
  ]) {
    testWidgets(name, (tester) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.windows;
      try {
        final stream = await pumpDemo(
          tester,
          brightness: brightness,
          size: size,
          locale: Locale(lang),
          comparedApps: ['firefox.exe', 'dwm.exe'],
          configure: (s) => s.overviewSection = OverviewSection.gpu,
        );
        // The last card of the page, or (before) the graphics cards.
        final byApp = find.byKey(
          const Key('gpu-memory-by-app'),
          skipOffstage: false,
        );
        await tester.ensureVisible(
          byApp.evaluate().isNotEmpty
              ? byApp
              : find.byKey(const Key('gpus'), skipOffstage: false),
        );
        await tester.pumpAndSettle();
        await _snap('gpu-$name');

        await tester.tap(find.byIcon(Icons.list_alt_outlined).first);
        await tester.pumpAndSettle();
        // Wide enough for every column beside the live panel.
        if (size == wide) {
          tester.view.physicalSize = const Size(1720, 900);
          await tester.pumpAndSettle();
        }
        await _snap('list-$name');
        tester.view.physicalSize = size;
        await tester.pumpAndSettle();
        if (size == wide) {
          final row = find.byKey(const Key('row-p:5411'));
          await tester.ensureVisible(row);
          await tester.tap(row);
          await tester.pump(const Duration(milliseconds: 50));
          await tester.tap(row);
          await tester.pumpAndSettle();
          await _snap('details-$name');
          await tester.sendKeyEvent(LogicalKeyboardKey.escape);
          await tester.pumpAndSettle();
          await tester.tap(find.byKey(const Key('compare-chart-cpu')));
          await tester.pumpAndSettle();
          await _snap('compare-$name');
        }
        await stream.close();
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    });
  }
}
