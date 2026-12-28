// Renders the notes on the timeline for review: the overview with notes,
// the event list, the dialog, the shortcut in the settings and the AI
// assistants' access, in English and German, light and dark, wide and narrow.
//
//   cd app && flutter test tool/notes_screenshots_test.dart --update-goldens
//
// The pictures land in app/build/design-review/<tag>/notes/ (tag as in
// design_review_test.dart). Needs the Rust core (`cargo build -p tm_bridge`).

import 'dart:io';

import 'package:a_better_taskmanager/src/model/mcp.dart';
import 'package:a_better_taskmanager/src/model/note_hotkey.dart';
import 'package:a_better_taskmanager/src/ui/mcp_dialog.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../test/mcp_dialog_test.dart' show FakeMcp;
import '../test/notes_test.dart' show FakeHotkey;
import 'demo.dart';

final _tag = Platform.environment['DESIGN_REVIEW_TAG'] ?? 'current';

Future<void> _snap(Finder finder, String name) => expectLater(
  finder,
  matchesGoldenFile('../build/design-review/$_tag/notes/$name.png'),
);

void main() {
  for (final (lang, brightness) in [
    ('en', Brightness.light),
    ('de', Brightness.dark),
  ]) {
    final theme = brightness == Brightness.dark ? 'dark' : 'light';
    final texts = lang == 'de'
        ? ['Schneegebiet erreicht', 'hier hat es geruckelt']
        : ['entered the snow area', 'it stuttered here'];
    for (final (width, size) in [(1440.0, 'wide'), (400.0, 'narrow')]) {
      final name = '$lang-$theme-$size';
      testWidgets(name, (tester) async {
        debugDefaultTargetPlatformOverride = TargetPlatform.windows;
        try {
          final sources = DemoSources();
          final history = sources.history;
          final hotkey = FakeHotkey();
          final stream = await pumpDemo(
            tester,
            brightness: brightness,
            size: Size(width, 900),
            locale: Locale(lang),
            sources: sources,
            noteHotkey: hotkey,
          );
          final add = find.byKey(const Key('note-add'));
          final page = find
              .byWidgetPredicate(
                (w) => w is Scrollable && w.axisDirection == AxisDirection.down,
              )
              .first;
          await _snap(find.byType(MaterialApp), '$name-empty');

          // Set over MCP or the shortcut some time ago.
          final start = demoStart.millisecondsSinceEpoch;
          final controller = demoController(tester);
          controller.putNotes([
            for (final (i, s) in [300, 395].indexed)
              await history.addNote(start + s * 1000, texts[i]),
            await history.addNote(start + 430 * 1000, ''),
          ]);
          await tester.pumpAndSettle();
          await tester.scrollUntilVisible(add, 200, scrollable: page);
          await tester.pumpAndSettle();
          await _snap(find.byType(MaterialApp), '$name-notes');

          await tester.tap(add);
          await tester.pumpAndSettle();
          await _snap(find.byType(MaterialApp), '$name-dialog');
          await tester.sendKeyEvent(LogicalKeyboardKey.escape);
          await tester.pumpAndSettle();

          final list = find.byKey(const Key('events'));
          await tester.scrollUntilVisible(list, 200, scrollable: page);
          await tester.ensureVisible(list);
          await tester.pumpAndSettle();
          await _snap(find.byType(MaterialApp), '$name-list');

          await tester.tap(find.byKey(const Key('settings')).first);
          await tester.pumpAndSettle();
          await tester.ensureVisible(
            find.byKey(const Key('settings-note-shortcut')),
          );
          await tester.pumpAndSettle();
          await _snap(find.byType(AlertDialog), '$name-shortcut');
          hotkey.taken = {NoteShortcut.ctrlShiftF11};
          await tester.sendKeyEvent(LogicalKeyboardKey.escape);
          await tester.pumpAndSettle();

          final context = tester.element(find.byType(Scaffold).first);
          showMcpDialog(context, FakeMcp(access: McpAccessLevel.readWrite));
          await tester.pumpAndSettle();
          await _snap(find.byType(AlertDialog), '$name-mcp');
          await tester.sendKeyEvent(LogicalKeyboardKey.escape);
          await tester.pumpAndSettle();
          await stream.close();
        } finally {
          debugDefaultTargetPlatformOverride = null;
        }
      });
    }
  }
}
