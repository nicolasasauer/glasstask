#ifndef RUNNER_NOTE_HOTKEY_H_
#define RUNNER_NOTE_HOTKEY_H_

#include <flutter/binary_messenger.h>
#include <flutter/encodable_value.h>
#include <flutter/method_channel.h>
#include <windows.h>

#include <memory>

// A key combination that reaches the app while another program has the
// focus, for the Dart side's NativeNoteHotkey (lib/src/model/note_hotkey.dart).
//
// Windows itself watches for it (RegisterHotKey) and sends one message per
// press: no keyboard hook, nothing runs in between, and no other key is seen.
class NoteHotkey {
 public:
  // |window| is the top-level window, which gets the message.
  NoteHotkey(flutter::BinaryMessenger* messenger, HWND window);
  ~NoteHotkey();

  NoteHotkey(const NoteHotkey&) = delete;
  NoteHotkey& operator=(const NoteHotkey&) = delete;

  // Handles the top-level window's message if it is the combination's;
  // returns whether it was.
  bool HandleMessage(UINT message, WPARAM wparam);

 private:
  bool Register(UINT modifiers, UINT key);
  void Unregister();

  HWND window_;
  bool registered_ = false;
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>> channel_;
};

#endif  // RUNNER_NOTE_HOTKEY_H_
