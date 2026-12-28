import 'dart:async';
import 'dart:io';

import 'package:a_better_taskmanager/src/model/app_settings.dart';
import 'package:a_better_taskmanager/src/model/events.dart';
import 'package:a_better_taskmanager/src/model/history.dart';
import 'package:a_better_taskmanager/src/model/monitor_controller.dart';
import 'package:a_better_taskmanager/src/model/note_hotkey.dart';
import 'package:a_better_taskmanager/src/model/notes.dart';
import 'package:a_better_taskmanager/src/rust/api/history.dart';
import 'package:a_better_taskmanager/src/rust/api/monitor.dart';
import 'package:a_better_taskmanager/src/ui/home_shell.dart';
import 'package:a_better_taskmanager/src/ui/live_area_chart.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'fake_history.dart';
import 'helpers.dart';
import 'process_actions_test.dart' show FakeActions;

class FakeHotkey implements NoteHotkey {
  ValueChanged<Duration>? handler;
  final registered = <NoteShortcut>[];
  final sounds = <bool>[];

  /// Combinations another program has.
  Set<NoteShortcut> taken = {};

  @override
  set onPressed(ValueChanged<Duration>? h) => handler = h;

  @override
  Future<bool> register(NoteShortcut shortcut) async {
    registered.add(shortcut);
    return !taken.contains(shortcut);
  }

  @override
  Future<void> confirm({required bool saved}) async => sounds.add(saved);
}

void main() {
  late StreamController<SystemSample> stream;
  late MonitorController controller;
  late FakeHistory history;

  setUp(() {
    stream = StreamController<SystemSample>();
    controller = MonitorController(stream.stream);
    history = FakeHistory();
  });
  tearDown(() async {
    controller.dispose();
    unawaited(stream.close());
  });

  Future<void> pumpShell(
    WidgetTester tester, {
    AppSettings? settings,
    NoteHotkey? hotkey,
    Locale locale = const Locale('en'),
    Size size = const Size(1200, 1600),
    int startMs = 0,
  }) async {
    tester.view.physicalSize = size;
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      localizedApp(
        HomeShell(
          controller: controller,
          settings: settings ?? AppSettings.inMemory(),
          history: history,
          sampleInterval: const Duration(milliseconds: 100),
          onSampleIntervalChanged: (_) {},
          processActions: FakeActions(),
          noteHotkey: hotkey,
        ),
        locale: locale,
      ),
    );
    for (var t = 0; t <= 60000; t += 1000) {
      stream.add(sample(t: startMs + t));
    }
    await tester.pumpAndSettle();
  }

  LiveAreaChart cpuChart(WidgetTester tester) => tester.widget(
    find.descendant(
      of: find.byKey(const Key('chart-cpu')),
      matching: find.byType(LiveAreaChart),
    ),
  );

  Future<void> write(WidgetTester tester, String text) async {
    await tester.enterText(find.byKey(const Key('note-text')), text);
    await tester.tap(find.byKey(const Key('note-save')));
    await tester.pumpAndSettle();
  }

  testWidgets('a note is added, changed and deleted', (tester) async {
    await pumpShell(tester);
    await tester.tap(find.byKey(const Key('note-add')));
    await tester.pumpAndSettle();
    await write(tester, 'entered the snow area');

    final note = history.storedEvents.single;
    expect((note.timestampMs, note.text), (60000, 'entered the snow area'));
    expect(cpuChart(tester).noteMarkers, [60000]);
    expect(cpuChart(tester).markers, [60000]);
    expect(cpuChart(tester).markerLabel!(60000), 'Note: entered the snow area');

    final edit = find.byKey(const Key('note-edit-60000'));
    await tester.scrollUntilVisible(
      edit,
      300,
      scrollable: find
          .byWidgetPredicate(
            (w) => w is Scrollable && w.axisDirection == AxisDirection.down,
          )
          .first,
    );
    await tester.pumpAndSettle();
    await tester.tap(edit);
    await tester.pumpAndSettle();
    expect(find.text('Edit note'), findsOneWidget);
    await write(tester, '  it   stuttered ');
    expect(find.text('Note: it stuttered'), findsOneWidget);

    await tester.tap(edit);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('note-delete')));
    await tester.pumpAndSettle();
    expect(history.storedEvents, isEmpty);
    expect(controller.events, isEmpty);
  });

  testWidgets('a note shows before the next sample over a long span', (
    tester,
  ) async {
    await pumpShell(tester);
    await tester.tap(find.text('5 min'));
    await tester.pumpAndSettle();
    // The charts redraw with this one, and not again for a while.
    stream.add(sample(t: 61000));
    await tester.pumpAndSettle();
    controller.putNotes([
      const MonitorEvent(50000, EventKind.note, text: 'here'),
    ]);
    await tester.pumpAndSettle();
    expect(cpuChart(tester).noteMarkers, [50000]);
  });

  testWidgets('N adds a note where the charts are paused', (tester) async {
    await pumpShell(tester);
    await tester.sendKeyEvent(LogicalKeyboardKey.space);
    await tester.pump();
    stream.add(sample(t: 70000));
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.keyN);
    await tester.pumpAndSettle();
    // The key itself isn't typed, and Enter saves.
    expect(
      tester
          .widget<TextField>(find.byKey(const Key('note-text')))
          .controller!
          .text,
      isEmpty,
    );
    await tester.enterText(find.byKey(const Key('note-text')), 'here');
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(history.storedEvents.single.timestampMs, 60000);
  });

  testWidgets('cancelling adds nothing', (tester) async {
    await pumpShell(tester);
    await tester.tap(find.byKey(const Key('note-add')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Cancel'));
    await tester.pumpAndSettle();
    expect(history.storedEvents, isEmpty);
  });

  testWidgets('without a history there is no button', (tester) async {
    history.error = 'disk full';
    await pumpShell(tester);
    expect(find.byKey(const Key('note-add')), findsNothing);
  });

  testWidgets('a stored span shows a new note at once, also while paused', (
    tester,
  ) async {
    history.stored = [for (var m = 0; m < 60; m++) historyPoint(m * 60000)];
    await pumpShell(
      tester,
      settings: AppSettings.inMemory()..chartRange = const Duration(hours: 1),
      startMs: 3540000,
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.space);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('note-add')));
    await tester.pumpAndSettle();
    await write(tester, 'boss fight');
    expect(cpuChart(tester).noteMarkers, [3600000]);
  });

  testWidgets('the shortcut marks the moment the keys were pressed', (
    tester,
  ) async {
    final hotkey = FakeHotkey();
    await pumpShell(
      tester,
      hotkey: hotkey,
      settings: AppSettings.inMemory()
        ..noteShortcut = NoteShortcut.ctrlShiftF11,
    );
    expect(hotkey.registered, [NoteShortcut.ctrlShiftF11]);

    final before = DateTime.now().millisecondsSinceEpoch;
    hotkey.handler!(const Duration(seconds: 2));
    await tester.pumpAndSettle();
    final note = history.storedEvents.single;
    expect(note.text, isNull);
    expect(note.timestampMs, closeTo(before - 2000, 1000));
    expect(hotkey.sounds, [true]);
    expect(find.byType(AlertDialog), findsNothing, reason: 'nothing pops up');

    // Not saved: a different sound.
    history.error = 'disk full';
    hotkey.handler!(Duration.zero);
    await tester.pumpAndSettle();
    expect(hotkey.sounds, [true, false]);
  });

  testWidgets('no key is taken until the user chooses one', (tester) async {
    final hotkey = FakeHotkey()..taken = {NoteShortcut.ctrlShiftF11};
    final settings = AppSettings.inMemory();
    await pumpShell(tester, hotkey: hotkey, settings: settings);
    expect(hotkey.registered, isEmpty);

    Future<void> choose(String label) async {
      final field = find.byKey(const Key('settings-note-shortcut'));
      await tester.ensureVisible(field);
      await tester.pumpAndSettle();
      await tester.tap(field);
      await tester.pumpAndSettle();
      await tester.tap(find.text(label).last);
      await tester.pumpAndSettle();
    }

    await tester.tap(find.byKey(const Key('settings')));
    await tester.pumpAndSettle();
    await choose('Ctrl + Shift + F11');
    expect(settings.noteShortcut, NoteShortcut.ctrlShiftF11);
    expect(find.textContaining('Another program already'), findsOneWidget);
    await choose('Ctrl + Alt + F11');
    expect(find.textContaining('Another program already'), findsNothing);
    expect(hotkey.registered, [
      NoteShortcut.ctrlShiftF11,
      NoteShortcut.ctrlAltF11,
    ]);
  });

  testWidgets('the shortcut is not offered where it cannot work', (
    tester,
  ) async {
    await pumpShell(tester);
    await tester.tap(find.byKey(const Key('settings')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('settings-note-shortcut')), findsNothing);
  });

  testWidgets('fits a phone-sized window in German', (tester) async {
    await pumpShell(
      tester,
      locale: const Locale('de'),
      size: const Size(360, 800),
    );
    await tester.ensureVisible(find.byKey(const Key('note-add')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('note-add')));
    await tester.pumpAndSettle();
    expect(find.text('Notiz hinzufügen'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  test('notes of others show up once', () async {
    stream.add(sample(t: 60000));
    await pumpEventQueue();
    final notes = Notes(history, controller);
    var changes = 0;
    controller.notesRevision.addListener(() => changes++);
    await notes.refresh();
    expect(changes, 0);

    history.foreignNotes = [
      const MonitorEvent(50000, EventKind.note, text: 'from an assistant'),
    ];
    await notes.refresh();
    expect(controller.events.single.text, 'from an assistant');
    // Seen again (the app's own notes come back this way): no change.
    controller.putNotes([
      const MonitorEvent(50000, EventKind.note, text: 'from an assistant'),
    ]);
    expect(controller.events, hasLength(1));
    expect(changes, 1);
  });

  test('a note deleted with the history is kept when changed', () async {
    stream.add(sample(t: 60000));
    await pumpEventQueue();
    final notes = Notes(history, controller);
    await notes.add(50000, 'a');
    history.storedEvents = [];
    await notes.change(controller.events.single, 'b');
    expect(history.storedEvents.single.text, 'b');
    expect(controller.events.single.text, 'b');
  });

  test('the history on disk keeps notes', () async {
    final dir = await Directory.systemTemp.createTemp('notes');
    await openHistory(
      directory: dir.path,
      fullSeconds: 3600,
      downsampledSeconds: 86400,
    );
    try {
      expect(await takeHistoryNotes(), isEmpty);
      final a = await addHistoryNote(timestampMs: 1000, text: 'a');
      final b = await addHistoryNote(timestampMs: 1000, text: '');
      expect((a.timestampMs, b.timestampMs, b.detail), (1000, 1001, null));
      expect(await takeHistoryNotes(), hasLength(2));
      expect(await takeHistoryNotes(), isEmpty);
      expect(await setHistoryNote(timestampMs: 1001, text: 'b'), isTrue);
      expect(await deleteHistoryNote(timestampMs: 1000), isTrue);
      final left = await historyEvents(fromMs: 0, toMs: 5000);
      expect([for (final e in left) (e.kind, e.detail)], [('note', 'b')]);
    } finally {
      await closeHistory();
      await dir.delete(recursive: true);
    }
  });

  test('notes keep their text when stored', () {
    const e = MonitorEvent(7, EventKind.note, text: 'it stuttered here');
    expect(storedDetail(e), 'it stuttered here');
    final back = eventFromStored(
      HistoryEvent(timestampMs: 7, kind: 'note', detail: storedDetail(e)),
    )!;
    expect((back.kind, back.text), (EventKind.note, 'it stuttered here'));
    expect(back.drive, isNull);
  });
}
