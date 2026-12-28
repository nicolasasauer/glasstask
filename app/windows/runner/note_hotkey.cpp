#include "note_hotkey.h"

#include <flutter/standard_method_codec.h>

#include <string>

namespace {

// Identifies the combination among the window's; any number of our own.
constexpr int kHotkeyId = 0x6754;

int IntArg(const flutter::EncodableMap& args, const char* key) {
  auto it = args.find(flutter::EncodableValue(std::string(key)));
  if (it == args.end()) return 0;
  const auto* value = std::get_if<int32_t>(&it->second);
  return value == nullptr ? 0 : *value;
}

}  // namespace

NoteHotkey::NoteHotkey(flutter::BinaryMessenger* messenger, HWND window)
    : window_(window) {
  channel_ = std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
      messenger, "glasstask/hotkey",
      &flutter::StandardMethodCodec::GetInstance());
  channel_->SetMethodCallHandler([this](const auto& call, auto result) {
    if (call.method_name() == "register") {
      const auto* args = std::get_if<flutter::EncodableMap>(call.arguments());
      if (args == nullptr) {
        result->Error("bad-arguments", "register needs modifiers and key");
        return;
      }
      const bool ok = Register(static_cast<UINT>(IntArg(*args, "modifiers")),
                               static_cast<UINT>(IntArg(*args, "key")));
      result->Success(flutter::EncodableValue(ok));
    } else if (call.method_name() == "confirm") {
      const auto* saved = std::get_if<bool>(call.arguments());
      MessageBeep(saved != nullptr && *saved ? MB_OK : MB_ICONERROR);
      result->Success();
    } else {
      result->NotImplemented();
    }
  });
}

NoteHotkey::~NoteHotkey() { Unregister(); }

bool NoteHotkey::Register(UINT modifiers, UINT key) {
  Unregister();
  // Without a key: turned off.
  if (key == 0) return true;
  // Held down, it counts once.
  registered_ =
      RegisterHotKey(window_, kHotkeyId, modifiers | MOD_NOREPEAT, key) != 0;
  return registered_;
}

void NoteHotkey::Unregister() {
  if (!registered_) return;
  UnregisterHotKey(window_, kHotkeyId);
  registered_ = false;
}

bool NoteHotkey::HandleMessage(UINT message, WPARAM wparam) {
  if (message != WM_HOTKEY || wparam != static_cast<WPARAM>(kHotkeyId)) {
    return false;
  }
  // When the keys were pressed, not when a busy computer got round to it:
  // the moment is what the note is about. Both count in the same
  // milliseconds and wrap around together.
  const DWORD age = GetTickCount() - static_cast<DWORD>(GetMessageTime());
  channel_->InvokeMethod(
      "pressed", std::make_unique<flutter::EncodableValue>(
                     static_cast<int32_t>(age < 60000 ? age : 0)));
  return true;
}
