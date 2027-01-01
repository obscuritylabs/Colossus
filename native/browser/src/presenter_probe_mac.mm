#include "colossus_browser_presenter.h"
#import <Cocoa/Cocoa.h>
#include <iostream>
#include <vector>

namespace {
struct Key {
  uint32_t kind, modifiers;
  int32_t code;
};
struct Owner {
  uintptr_t view = 0;
  bool destroy_on_focus = false, destroyed = false, capture = false;
  std::vector<Key> keys;
  std::vector<uint16_t> text;
};
void Input(void* raw, const colossus_cef_input* input) {
  auto& owner = *static_cast<Owner*>(raw);
  if (!owner.capture) return;
  if (input->kind == COLOSSUS_CEF_KEY_DOWN || input->kind == COLOSSUS_CEF_KEY_UP)
    owner.keys.push_back({input->kind, input->modifiers, input->key_code});
  if (input->kind == COLOSSUS_CEF_IME_COMMIT && input->text)
    owner.text.assign(input->text, input->text + input->text_units);
}
void Focus(void* raw, int32_t focused) {
  auto& owner = *static_cast<Owner*>(raw);
  if (focused && owner.destroy_on_focus) {
    owner.destroy_on_focus = false;
    owner.destroyed = colossus_presenter_destroy(owner.view) == COLOSSUS_CEF_OK;
  }
}
NSWindow* Parent() {
  auto* window = [[NSWindow alloc] initWithContentRect:NSMakeRect(100, 100, 160, 160)
    styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
  [window setReleasedWhenClosed:NO]; return window;
}
bool Prepare(NSWindow* window, Owner& owner, const std::vector<uint8_t>& pixels) {
  owner.view = colossus_presenter_create(reinterpret_cast<uintptr_t>(window.contentView), &owner, Input, Focus);
  return owner.view && colossus_presenter_lease(owner.view, 1, 1500) == COLOSSUS_CEF_OK &&
    colossus_presenter_bounds(owner.view, {0, 0, 64, 64}) == COLOSSUS_CEF_OK &&
    colossus_presenter_frame(owner.view, 64, 64, pixels.data(), pixels.size()) == COLOSSUS_CEF_OK &&
    colossus_presenter_visible(owner.view, 1) == COLOSSUS_CEF_OK;
}
bool Keyboard(NSWindow* window, NSView* child, Owner& owner) {
  if (![window makeFirstResponder:child] || window.firstResponder != child) {
    std::cerr << "native_presenter_responder=failed\n";
    return false;
  }
  // A has native key code zero. Shortcuts must not synthesize printable text.
  auto key = [&](NSEventType kind, NSEventModifierFlags flags) {
    return [NSEvent keyEventWithType:kind location:NSZeroPoint
      modifierFlags:flags timestamp:0
      windowNumber:window.windowNumber context:nil characters:@"A" charactersIgnoringModifiers:@"A"
      isARepeat:NO keyCode:0];
  };
  owner.capture = true;
  [child keyDown:key(NSEventTypeKeyDown, NSEventModifierFlagShift | NSEventModifierFlagCommand)];
  [child keyUp:key(NSEventTypeKeyUp, NSEventModifierFlagShift | NSEventModifierFlagCommand)];
  if (owner.keys.size() != 2 || !owner.text.empty()) return false;
  if (owner.keys[0].kind != COLOSSUS_CEF_KEY_DOWN || owner.keys[1].kind != COLOSSUS_CEF_KEY_UP)
    return false;
  for (const auto& transition : owner.keys)
    if (transition.code != 0x141 || transition.modifiers != 0x82) return false;
  id<NSTextInputClient> client = (id<NSTextInputClient>)child;
  [client doCommandBySelector:@selector(moveLeft:)];
  if (owner.keys.size() != 4 || owner.keys[2].code != 0x7c25 || owner.keys[3].code != 0x7c25)
    return false;
  if (![child performKeyEquivalent:key(NSEventTypeKeyDown, NSEventModifierFlagCommand)] ||
      owner.keys.size() != 6 || owner.keys[4].code != 0x141 || owner.keys[5].modifiers != 128)
    return false;
  [client insertText:@"é😀" replacementRange:NSMakeRange(NSNotFound, 0)];
  owner.capture = false;
  return owner.text == std::vector<uint16_t>{0xe9, 0xd83d, 0xde00};
}
bool Activate(NSWindow* window) {
  [[NSRunningApplication currentApplication] activateWithOptions:NSApplicationActivateAllWindows];
  [window makeKeyAndOrderFront:nil];
  [NSApp activateIgnoringOtherApps:YES];
  // AppKit delivers activation asynchronously via NSApplication. Running
  // only the timer loop can leave a standalone executable without key focus.
  NSDate* until = [NSDate dateWithTimeIntervalSinceNow:.8];
  while ((!NSApp.active || !window.keyWindow) && until.timeIntervalSinceNow > 0) {
    NSEvent* event = [NSApp nextEventMatchingMask:NSEventMaskAny
      untilDate:[NSDate dateWithTimeIntervalSinceNow:.01] inMode:NSDefaultRunLoopMode dequeue:YES];
    if (event) [NSApp sendEvent:event];
  }
  if (!NSApp.active || !window.keyWindow) {
    std::cerr << "active=" << static_cast<bool>(NSApp.active)
      << " key=" << static_cast<bool>(window.keyWindow)
      << " visible=" << static_cast<bool>(window.visible) << "\n";
    return false;
  }
  return true;
}
bool Snapshot(NSWindow* window, Owner& owner, const std::vector<uint8_t>& pixels) {
  const auto view = colossus_presenter_snapshot_create(reinterpret_cast<uintptr_t>(window.contentView));
  NSView* child = window.contentView.subviews.lastObject;
  if (!view || !child || !child.hidden || child.acceptsFirstResponder || [child becomeFirstResponder])
    return false;
  const colossus_cef_bounds bounds{8, 12, 64, 64};
  auto show = [&](uintptr_t handle, uint64_t epoch, uint32_t ttl, size_t bytes) {
    return colossus_presenter_snapshot_show(handle, epoch, ttl, bounds, 64, 64, pixels.data(), bytes);
  };
  if (show(owner.view, 2, 1500, pixels.size()) == COLOSSUS_CEF_OK ||
      show(view, 0, 1500, pixels.size()) == COLOSSUS_CEF_OK ||
      show(view, 1, 1501, pixels.size()) == COLOSSUS_CEF_OK ||
      show(view, 1, 1500, pixels.size() - 1) == COLOSSUS_CEF_OK ||
      show(view, 1, 1500, pixels.size()) != COLOSSUS_CEF_OK || child.hidden ||
      child.acceptsFirstResponder || [child becomeFirstResponder] ||
      show(view, 1, 1500, pixels.size()) == COLOSSUS_CEF_OK ||
      colossus_presenter_lease(view, 2, 1500) == COLOSSUS_CEF_OK ||
      colossus_presenter_frame(view, 64, 64, pixels.data(), pixels.size()) == COLOSSUS_CEF_OK ||
      colossus_presenter_visible(view, 1) == COLOSSUS_CEF_OK ||
      colossus_presenter_visible(view, 0) != COLOSSUS_CEF_OK || !child.hidden ||
      show(view, 1, 1500, pixels.size()) == COLOSSUS_CEF_OK ||
      show(view, 2, 20, pixels.size()) != COLOSSUS_CEF_OK) return false;
  [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.175]];
  return child.hidden && show(view, 2, 1500, pixels.size()) != COLOSSUS_CEF_OK &&
    colossus_presenter_destroy(view) == COLOSSUS_CEF_OK &&
    show(view, 3, 1500, pixels.size()) != COLOSSUS_CEF_OK;
}
}
int main() {
  @autoreleasepool {
    [NSApplication sharedApplication]; [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
    [NSApp finishLaunching];
    std::vector<uint8_t> pixels(64 * 64 * 4, 255);
    NSWindow* first = Parent(); Owner owner;
    if (!Prepare(first, owner, pixels)) return 1;
    const auto retired = owner.view;
    [first close];
    if (colossus_presenter_destroy(retired) != COLOSSUS_CEF_OK ||
        colossus_presenter_frame(retired, 64, 64, pixels.data(), pixels.size()) == COLOSSUS_CEF_OK) return 1;
    [first release];
    NSWindow* second = Parent(); Owner replacement;
    if (!Prepare(second, replacement, pixels) || replacement.view == retired ||
        colossus_presenter_visible(retired, 1) == COLOSSUS_CEF_OK) return 1;
    if (!Activate(second)) {
      std::cerr << "native_presenter_activation=failed\n"; return 1;
    }
    [second makeFirstResponder:nil];
    NSView* child = second.contentView.subviews.lastObject;
    if (!child || !Keyboard(second, child, replacement)) {
      std::cerr << "native_presenter_keyboard=failed\n"; return 1;
    }
    [second makeFirstResponder:nil];
    if (!Snapshot(second, replacement, pixels)) {
      std::cerr << "native_presenter_snapshot=failed\n"; return 1;
    }
    replacement.destroy_on_focus = true;
    [second makeFirstResponder:child];
    if (!replacement.destroyed || colossus_presenter_destroy(replacement.view) != COLOSSUS_CEF_OK) return 1;
    [second close]; [second release];
    std::cout << "native_presenter_parent_close=passed native_presenter_reentrant_close=passed "
      "native_presenter_identity_reuse=passed native_presenter_keyboard=passed native_presenter_snapshot=passed\n";
  }
  return 0;
}
