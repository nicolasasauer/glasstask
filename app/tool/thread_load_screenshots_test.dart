// Renders a game held back by a single thread: the mark beside its CPU value
// in the process list (with the "Busiest thread" column switched on) and the
// busiest thread in its details, in English and German, light and dark, wide
// and narrow.
//
//   cd app && flutter test tool/thread_load_screenshots_test.dart --update-goldens
//
// The pictures land in app/build/design-review/<tag>/thread-load/ (tag as
// in design_review_test.dart). Needs the Rust core (`cargo build -p tm_bridge`).

import 'dart:io';

import 'package:a_better_taskmanager/src/model/process_columns.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'demo.dart';

final _tag = Platform.environment['DESIGN_REVIEW_TAG'] ?? 'current';

Future<void> _snap(String name) => expectLater(
  find.byType(MaterialApp),
  matchesGoldenFile('../build/design-review/$_tag/thread-load/$name.png'),
);

void main() {
  for (final (name, lang, brightness, size) in [
    ('en-light-wide', 'en', Brightness.light, const Size(1440, 900)),
    ('de-dark-wide', 'de', Brightness.dark, const Size(1440, 900)),
    ('de-light-narrow', 'de', Brightness.light, const Size(420, 900)),
  ]) {
    testWidgets(name, (tester) async {
      debugDefaultTargetPlatformOverride = TargetPlatform.windows;
      try {
        final stream = await pumpDemo(
          tester,
          brightness: brightness,
          size: size,
          locale: Locale(lang),
          game: true,
          configure: (s) => s.processColumns = ColumnLayout.defaults
              .withVisible(ProcessColumn.thread, true),
        );
        await tester.tap(find.byIcon(Icons.list_alt_outlined).first);
        await tester.pumpAndSettle();
        await _snap('list-$name');
        final row = find.byKey(const Key('row-p:9200'));
        await tester.tap(row);
        await tester.pump(const Duration(milliseconds: 50));
        await tester.tap(row);
        await tester.pumpAndSettle();
        await tester.ensureVisible(
          find.byKey(const Key('details-busiest-thread')),
        );
        await tester.pumpAndSettle();
        await _snap('details-$name');
        await stream.close();
      } finally {
        debugDefaultTargetPlatformOverride = null;
      }
    });
  }
}
