import 'events.dart';
import 'history.dart';
import 'monitor_controller.dart';

/// The user's notes on the timeline: kept in the history on disk, and shown
/// among the events at once.
class Notes {
  const Notes(this.history, this.controller);

  /// Longest text, as the Rust core cuts it (`NOTE_MAX_CHARS`).
  static const maxLength = 300;

  final HistoryService history;
  final MonitorController controller;

  /// Adds a note at [timestampMs]; without [text] it is a bare mark, whose
  /// text can be added later.
  Future<void> add(int timestampMs, [String text = '']) async {
    controller.putNotes([await history.addNote(timestampMs, text)]);
  }

  /// Changes the text of [note]. If it is gone (the history was deleted
  /// meanwhile), it is added again: the user just wrote it.
  Future<void> change(MonitorEvent note, String text) async {
    if (!await history.setNote(note.timestampMs, text)) {
      controller.removeNote(note.timestampMs);
      return add(note.timestampMs, text);
    }
    // One line, as the core keeps it.
    final kept = text.trim().replaceAll(RegExp(r'\s+'), ' ');
    controller.putNotes([
      MonitorEvent(
        note.timestampMs,
        EventKind.note,
        text: kept.isEmpty ? null : kept,
      ),
    ]);
  }

  Future<void> delete(MonitorEvent note) async {
    await history.deleteNote(note.timestampMs);
    controller.removeNote(note.timestampMs);
  }

  /// Shows the notes added since the last call by someone else: an
  /// assistant adds them straight to the history, over the MCP server.
  Future<void> refresh() async =>
      controller.putNotes(await history.takeNotes());
}
