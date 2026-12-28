import 'package:flutter/services.dart';

/// The key combination that marks the moment from any program, a game in
/// full screen too. A fixed choice of combinations that games and Windows
/// rarely use; F12 is left out, as Windows reserves it for debuggers.
enum NoteShortcut {
  /// None: no key is taken from other programs. The default.
  off(0, 0),
  ctrlShiftF11(_control | _shift, _f11),
  ctrlShiftF10(_control | _shift, _f10),
  ctrlAltF11(_control | _alt, _f11),
  ctrlAltF10(_control | _alt, _f10),
  pause(0, 0x13);

  const NoteShortcut(this.modifiers, this.key);

  // As RegisterHotKey takes them (MOD_* and VK_*).
  static const _alt = 1, _control = 2, _shift = 4;
  static const _f10 = 0x79, _f11 = 0x7A;

  final int modifiers;
  final int key;
}

/// A key combination that works while another program has the focus.
abstract interface class NoteHotkey {
  /// Called with how long ago the keys were pressed.
  set onPressed(ValueChanged<Duration>? handler);

  /// Takes [shortcut] instead of the one before; `false` if another
  /// program has it already. [NoteShortcut.off] gives it back.
  Future<bool> register(NoteShortcut shortcut);

  /// Plays a short system sound: whether the note was [saved]. In a game
  /// nothing else tells.
  Future<void> confirm({required bool saved});
}

/// The Windows runner's own code (windows/runner/note_hotkey.cpp), over a
/// method channel.
class NativeNoteHotkey implements NoteHotkey {
  NativeNoteHotkey() {
    _channel.setMethodCallHandler((call) async {
      if (call.method == 'pressed') {
        _onPressed?.call(Duration(milliseconds: call.arguments as int));
      }
    });
  }

  static const _channel = MethodChannel('glasstask/hotkey');

  ValueChanged<Duration>? _onPressed;

  @override
  set onPressed(ValueChanged<Duration>? handler) => _onPressed = handler;

  @override
  Future<bool> register(NoteShortcut shortcut) async =>
      await _channel.invokeMethod<bool>('register', {
        'modifiers': shortcut.modifiers,
        'key': shortcut.key,
      }) ??
      false;

  @override
  Future<void> confirm({required bool saved}) =>
      _channel.invokeMethod<void>('confirm', saved);
}
