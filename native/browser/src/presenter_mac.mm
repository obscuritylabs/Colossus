#include "colossus_browser_presenter.h"
#include "presenter_policy_win.h"
#import <Cocoa/Cocoa.h>
#include <map>
#include <vector>
#include <algorithm>
#include <chrono>

@interface ColossusOwnedPixels : NSView <NSTextInputClient> {
 @public
  void* owner;
  colossus_presenter_input_fn input;
  colossus_presenter_focus_fn focus;
  std::vector<uint8_t> pixels;
  uint32_t pixelWidth, pixelHeight;
  NSString* marked;
  NSTrackingArea* tracking;
  NSTimer* leaseTimer;
  uint64_t epoch;
  uint32_t lastModifiers;
  BOOL interpretingKey;
  BOOL retired;
  BOOL snapshot;
  std::chrono::steady_clock::time_point deadline;
}
- (BOOL)liveInput;
- (void)sendInput:(const colossus_cef_input*)value;
- (void)sendFocus:(BOOL)value;
@end
namespace {
uint32_t Modifiers(NSEvent* event) {
  uint32_t flags = 0;
  if (event.modifierFlags & NSEventModifierFlagShift) flags |= 2;
  if (event.modifierFlags & NSEventModifierFlagControl) flags |= 4;
  if (event.modifierFlags & NSEventModifierFlagOption) flags |= 8;
  if (event.modifierFlags & NSEventModifierFlagCommand) flags |= 128;
  return flags;
}
int32_t PackedKey(uint16_t native, int32_t vk) {
  if (native > 127 || vk <= 0 || vk > 255) return 0;
  // A native code of zero is the A key. Reserve a zero high byte for legacy input.
  return ((native + 1) << 8) | vk;
}
int32_t VirtualKey(NSEvent* event) {
  switch (event.keyCode) {
    case 36: case 76: return 13; case 48: return 9; case 49: return 32;
    case 51: return 8; case 53: return 27; case 117: return 46;
    case 123: return 37; case 124: return 39; case 125: return 40; case 126: return 38;
    case 115: return 36; case 119: return 35; case 116: return 33; case 121: return 34;
    case 122: return 112; case 120: return 113; case 99: return 114; case 118: return 115;
    case 96: return 116; case 97: return 117; case 98: return 118; case 100: return 119;
    case 101: return 120; case 109: return 121; case 103: return 122; case 111: return 123;
  }
  NSString* text = event.charactersIgnoringModifiers;
  const unichar unit = text.length == 1 ? [text characterAtIndex:0] : 0;
  if (unit >= 'a' && unit <= 'z') return unit - 'a' + 'A';
  if ((unit >= 'A' && unit <= 'Z') || (unit >= '0' && unit <= '9')) return unit;
  switch (unit) {
    case ';': return 186; case '=': return 187; case ',': return 188; case '-': return 189;
    case '.': return 190; case '/': return 191; case '`': return 192; case '[': return 219;
    case '\\': return 220; case ']': return 221; case '\'': return 222;
  }
  // Shifted punctuation and layouts with non-Latin text still need a matched
  // raw transition. The actual characters are supplied by NSTextInputClient.
  constexpr uint8_t physical[] = {
    'A','S','D','F','H','G','Z','X','C','V',226,'B','Q','W','E','R',
    'Y','T','1','2','3','4','6','5',187,'9','7',189,'8','0',221,'O',
    'U',219,'I','P',13,'L','J',222,'K',186,220,188,191,'N','M',190,
    9,32,192,8
  };
  return event.keyCode < sizeof(physical) ? physical[event.keyCode] : 0;
}
int32_t Key(NSEvent* event) {
  return PackedKey(event.keyCode, VirtualKey(event));
}
}
@implementation ColossusOwnedPixels
- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstResponder { return !snapshot && !retired; }
- (BOOL)liveInput {
  return colossus::PresenterRoutesInput(snapshot, !retired && epoch && std::chrono::steady_clock::now() < deadline,
    !self.hidden, self.window.keyWindow && NSApp.active) && self.window.firstResponder == self;
}
- (void)sendInput:(const colossus_cef_input*)value { if (!retired && !snapshot) input(owner, value); }
- (void)sendFocus:(BOOL)value { if (!retired && !snapshot) focus(owner, value ? 1 : 0); }
- (BOOL)becomeFirstResponder {
  if (snapshot || retired || !epoch || std::chrono::steady_clock::now() >= deadline || self.hidden || !self.window.keyWindow || !NSApp.active) return NO;
  [self retain]; [self sendFocus:YES]; const BOOL active = !retired; [self release]; return active;
}
- (BOOL)resignFirstResponder {
  [self retain]; lastModifiers = 0; [self unmarkText]; [self sendFocus:NO]; [self release]; return YES;
}
- (void)updateTrackingAreas {
  if (snapshot) { [super updateTrackingAreas]; return; }
  if (tracking) { [self removeTrackingArea:tracking]; [tracking release]; }
  tracking = [[NSTrackingArea alloc] initWithRect:self.bounds options:NSTrackingMouseMoved |
    NSTrackingActiveInKeyWindow | NSTrackingInVisibleRect owner:self userInfo:nil];
  [self addTrackingArea:tracking]; [super updateTrackingAreas];
}
- (void)drawRect:(NSRect)rect {
  [[NSColor whiteColor] setFill]; NSRectFill(rect);
  if (pixels.empty() || !epoch || std::chrono::steady_clock::now() >= deadline) return;
  CGDataProviderRef provider = CGDataProviderCreateWithData(nullptr, pixels.data(), pixels.size(), nullptr);
  if (!provider) return;
  CGColorSpaceRef colors = CGColorSpaceCreateDeviceRGB();
  if (!colors) { CGDataProviderRelease(provider); return; }
  CGImageRef image = CGImageCreate(pixelWidth, pixelHeight, 8, 32, pixelWidth * 4, colors,
    static_cast<CGBitmapInfo>(kCGImageAlphaPremultipliedFirst) | kCGBitmapByteOrder32Little,
    provider, nullptr, false, kCGRenderingIntentDefault);
  if (image) {
    CGContextRef context = [[NSGraphicsContext currentContext] CGContext];
    CGContextSaveGState(context); CGContextTranslateCTM(context, 0, self.bounds.size.height);
    CGContextScaleCTM(context, 1, -1); CGContextDrawImage(context, self.bounds, image);
    CGContextRestoreGState(context); CGImageRelease(image);
  }
  CGColorSpaceRelease(colors); CGDataProviderRelease(provider);
}
- (void)sendMouse:(NSEvent*)event kind:(uint32_t)kind button:(int32_t)button {
  if (snapshot || retired || !epoch || std::chrono::steady_clock::now() >= deadline || self.hidden || !self.window.keyWindow || !NSApp.active || !pixelWidth || !pixelHeight) return;
  NSPoint point = [self convertPoint:event.locationInWindow fromView:nil];
  if (point.x < 0 || point.y < 0 || point.x >= self.bounds.size.width || point.y >= self.bounds.size.height) return;
  colossus_cef_input value{}; value.version = 1; value.kind = kind; value.button = button;
  value.x = static_cast<int32_t>(point.x * pixelWidth / self.bounds.size.width);
  value.y = static_cast<int32_t>(point.y * pixelHeight / self.bounds.size.height);
  value.modifiers = Modifiers(event);
  if (kind == COLOSSUS_CEF_MOUSE_WHEEL) {
    value.wheel_x = static_cast<int32_t>(std::max(-4096.0, std::min(4096.0, event.scrollingDeltaX)));
    value.wheel_y = static_cast<int32_t>(std::max(-4096.0, std::min(4096.0, event.scrollingDeltaY)));
  }
  [self sendInput:&value];
}
- (void)mouseMoved:(NSEvent*)event { [self sendMouse:event kind:COLOSSUS_CEF_MOUSE_MOVE button:0]; }
- (void)mouseDragged:(NSEvent*)event { [self mouseMoved:event]; }
- (void)pressMouse:(NSEvent*)event button:(int32_t)button {
  if (snapshot || retired) return;
  [self retain]; [self.window makeFirstResponder:self];
  [self sendMouse:event kind:COLOSSUS_CEF_MOUSE_DOWN button:button]; [self release];
}
- (void)mouseDown:(NSEvent*)event { [self pressMouse:event button:0]; }
- (void)mouseUp:(NSEvent*)event { [self sendMouse:event kind:COLOSSUS_CEF_MOUSE_UP button:0]; }
- (void)rightMouseDown:(NSEvent*)event { [self pressMouse:event button:2]; }
- (void)rightMouseUp:(NSEvent*)event { [self sendMouse:event kind:COLOSSUS_CEF_MOUSE_UP button:2]; }
- (void)otherMouseDown:(NSEvent*)event { [self pressMouse:event button:1]; }
- (void)otherMouseUp:(NSEvent*)event { [self sendMouse:event kind:COLOSSUS_CEF_MOUSE_UP button:1]; }
- (void)scrollWheel:(NSEvent*)event { [self sendMouse:event kind:COLOSSUS_CEF_MOUSE_WHEEL button:0]; }
- (void)sendKeyPair:(int32_t)key modifiers:(uint32_t)modifiers {
  colossus_cef_input value{}; value.version = 1; value.kind = COLOSSUS_CEF_KEY_DOWN;
  value.key_code = key; value.modifiers = modifiers;
  [self retain]; [self sendInput:&value];
  if ([self liveInput]) { value.kind = COLOSSUS_CEF_KEY_UP; [self sendInput:&value]; }
  [self release];
}
- (BOOL)performKeyEquivalent:(NSEvent*)event {
  // AppKit tries menu equivalents before keyDown and can consume keyUp.
  // Only route editing shortcuts to the focused view. Never read the pasteboard here.
  if (![self liveInput] || event.type != NSEventTypeKeyDown) return NO;
  const auto modifiers = Modifiers(event);
  const int32_t key = Key(event), vk = key & 0xff;
  if ((modifiers == 128 && (vk == 'A' || vk == 'C' || vk == 'V' || vk == 'X' || vk == 'Z')) ||
      (modifiers == (128 | 2) && vk == 'Z')) {
    [self sendKeyPair:key modifiers:modifiers];
    return YES;
  }
  return NO;
}
- (void)keyDown:(NSEvent*)event {
  if (![self liveInput]) return;
  [self retain];
  colossus_cef_input value{}; value.version = 1; value.kind = COLOSSUS_CEF_KEY_DOWN;
  value.key_code = Key(event); value.modifiers = Modifiers(event);
  if (value.key_code) [self sendInput:&value];
  if ([self liveInput] && !(value.modifiers & (4 | 128))) {
    interpretingKey = value.key_code != 0; [self interpretKeyEvents:@[event]]; interpretingKey = NO;
  }
  [self release];
}
- (void)keyUp:(NSEvent*)event {
  if (![self liveInput]) return;
  colossus_cef_input value{}; value.version = 1; value.kind = COLOSSUS_CEF_KEY_UP;
  value.key_code = Key(event); value.modifiers = Modifiers(event);
  if (value.key_code) [self sendInput:&value];
}
- (void)flagsChanged:(NSEvent*)event {
  if (![self liveInput]) { lastModifiers = 0; return; }
  [self retain];
  const uint32_t current = Modifiers(event), changed = current ^ lastModifiers;
  lastModifiers = current;
  const uint32_t flags[] = {2, 4, 8, 128}; const int32_t keys[] = {16, 17, 18, 91};
  const uint16_t left[] = {56, 59, 58, 55}, right[] = {60, 62, 61, 54};
  for (size_t i = 0; i < 4 && [self liveInput]; ++i) if (changed & flags[i]) {
    const bool rightSide = event.keyCode == right[i];
    colossus_cef_input value{}; value.version = 1; value.modifiers = current;
    value.key_code = PackedKey(rightSide ? right[i] : left[i], rightSide && keys[i] == 91 ? 92 : keys[i]);
    value.kind = current & flags[i] ? COLOSSUS_CEF_KEY_DOWN : COLOSSUS_CEF_KEY_UP; [self sendInput:&value];
  }
  [self release];
}
- (void)insertText:(id)string replacementRange:(NSRange)range {
  (void)range;
  NSString* text = [string isKindOfClass:[NSAttributedString class]] ? [string string] : string;
  if (![self liveInput] || ![text isKindOfClass:[NSString class]] || text.length == 0 || text.length > 4096) return;
  std::vector<uint16_t> units(text.length); [text getCharacters:units.data() range:NSMakeRange(0, text.length)];
  colossus_cef_input value{}; value.version = 1; value.kind = COLOSSUS_CEF_IME_COMMIT;
  [marked release]; marked = nil;
  value.text = units.data(); value.text_units = units.size(); [self sendInput:&value];
}
- (void)setMarkedText:(id)string selectedRange:(NSRange)selection replacementRange:(NSRange)range {
  (void)selection; (void)range;
  NSString* text = [string isKindOfClass:[NSAttributedString class]] ? [string string] : string;
  if (![self liveInput] || ![text isKindOfClass:[NSString class]] || text.length > 4096) return;
  [marked release]; marked = [text copy];
}
- (void)unmarkText {
  [marked release]; marked = nil;
  colossus_cef_input value{}; value.version = 1; value.kind = COLOSSUS_CEF_IME_CANCEL; [self sendInput:&value];
}
- (BOOL)hasMarkedText { return marked.length > 0; }
- (NSRange)markedRange { return marked ? NSMakeRange(0, marked.length) : NSMakeRange(NSNotFound, 0); }
- (NSRange)selectedRange { return NSMakeRange(NSNotFound, 0); }
- (NSArray*)validAttributesForMarkedText { return @[]; }
- (NSAttributedString*)attributedSubstringForProposedRange:(NSRange)range actualRange:(NSRangePointer)actual {
  (void)range; if (actual) *actual = NSMakeRange(NSNotFound, 0); return nil;
}
- (NSUInteger)characterIndexForPoint:(NSPoint)point { (void)point; return NSNotFound; }
- (NSRect)firstRectForCharacterRange:(NSRange)range actualRange:(NSRangePointer)actual {
  (void)range; if (actual) *actual = NSMakeRange(NSNotFound, 0);
  return [self.window convertRectToScreen:[self convertRect:self.bounds toView:nil]];
}
- (void)doCommandBySelector:(SEL)selector {
  if (![self liveInput] || interpretingKey) return;
  int32_t key = 0;
  if (selector == @selector(deleteBackward:)) key = PackedKey(51, 8);
  else if (selector == @selector(insertNewline:)) key = PackedKey(36, 13);
  else if (selector == @selector(insertTab:)) key = PackedKey(48, 9);
  else if (selector == @selector(moveLeft:)) key = PackedKey(123, 37);
  else if (selector == @selector(moveUp:)) key = PackedKey(126, 38);
  else if (selector == @selector(moveRight:)) key = PackedKey(124, 39);
  else if (selector == @selector(moveDown:)) key = PackedKey(125, 40);
  if (key) [self sendKeyPair:key modifiers:lastModifiers];
}
- (void)expireLease:(NSTimer*)timer {
  (void)timer;
  if (epoch && std::chrono::steady_clock::now() >= deadline && !self.hidden) {
    [self retain]; pixels.clear(); pixels.shrink_to_fit(); lastModifiers = 0;
    [self setHidden:YES]; [self unmarkText]; [self sendFocus:NO]; [self release];
  }
}
- (void)dealloc { [marked release]; if (tracking) [tracking release]; [leaseTimer invalidate]; [leaseTimer release]; [super dealloc]; }
@end
namespace {
std::map<uintptr_t, ColossusOwnedPixels*> views;
uintptr_t next_handle = 1;
ColossusOwnedPixels* Lookup(uintptr_t handle) {
  if (![NSThread isMainThread]) return nil;
  const auto found = views.find(handle); return found == views.end() ? nil : found->second;
}
#ifndef NDEBUG
NSWindow* AcceptanceWindow(uintptr_t parent) {
  if (![NSThread isMainThread] || !parent || !NSApp) return nil;
  // The pointer comes only from the fixture's retained Tauri window on this
  // main thread. Refuse any view that does not belong to this application.
  NSView* native_parent = reinterpret_cast<NSView*>(parent);
  if (![native_parent isKindOfClass:[NSView class]]) return nil;
  NSWindow* window = native_parent.window;
  return window && [NSApp.windows containsObject:window] ? window : nil;
}
#endif
}
#ifndef NDEBUG
extern "C" int32_t colossus_presenter_acceptance_activate_parent(uintptr_t parent) {
  if (![NSThread isMainThread]) return COLOSSUS_CEF_WRONG_THREAD;
  NSWindow* window = AcceptanceWindow(parent);
  if (!window || !window.visible) return COLOSSUS_CEF_CLOSED;
  // A direct LaunchServices start can be registered yet inactive. Request only
  // this process/window; a separate query still has to observe OS acceptance.
  [[NSRunningApplication currentApplication] activateWithOptions:NSApplicationActivateAllWindows];
  if (@available(macOS 14.0, *)) [NSApp activate];
  else [NSApp activateIgnoringOtherApps:YES];
  [window makeKeyAndOrderFront:nil];
  return COLOSSUS_CEF_OK;
}
extern "C" int32_t colossus_presenter_acceptance_focus_state(uintptr_t parent, uint32_t* flags) {
  if (![NSThread isMainThread]) return COLOSSUS_CEF_WRONG_THREAD;
  if (!parent || !flags || !NSApp) return COLOSSUS_CEF_INVALID;
  NSView* native_parent = reinterpret_cast<NSView*>(parent);
  if (![native_parent isKindOfClass:[NSView class]]) return COLOSSUS_CEF_INVALID;
  NSWindow* window = native_parent.window;
  uint32_t state = 0;
  if (window) {
    state |= 1u;  // The retained Tauri parent is attached to a window.
    if ([NSApp.windows containsObject:window]) state |= 2u;
    if (window.visible) state |= 4u;
    if (window.keyWindow) state |= 16u;
    if (NSApp.keyWindow == window) state |= 32u;
  }
  if (NSApp.active) state |= 8u;
  *flags = state;
  return COLOSSUS_CEF_OK;
}
extern "C" int32_t colossus_presenter_acceptance_hidden(uintptr_t view) {
  if (![NSThread isMainThread]) return COLOSSUS_CEF_WRONG_THREAD;
  ColossusOwnedPixels* native_view = Lookup(view);
  if (!native_view) return COLOSSUS_CEF_CLOSED;
  // Explicit viewport revocation resets the deadline; passive lease expiry
  // hides pixels but leaves its expired deadline for this probe to reject.
  return native_view.hidden && native_view->pixels.empty() &&
      native_view->deadline == std::chrono::steady_clock::time_point{} ? 1 : 0;
}
#endif
namespace {
uintptr_t Create(uintptr_t parent, void* owner, colossus_presenter_input_fn input,
    colossus_presenter_focus_fn focus, bool snapshot) {
  if (![NSThread isMainThread] || !parent || !next_handle ||
      (!snapshot && (!owner || !input || !focus))) return 0;
  // Parent is supplied only by the native owning application's trusted adapter.
  NSView* native_parent = reinterpret_cast<NSView*>(parent);
  if (![native_parent isKindOfClass:[NSView class]] || !native_parent.window) return 0;
  auto* view = [[ColossusOwnedPixels alloc] initWithFrame:NSMakeRect(0, 0, 16, 16)];
  if (!view) return 0;
  view->snapshot = snapshot; view->owner = owner; view->input = input; view->focus = focus;
  [view setHidden:YES]; [native_parent addSubview:view];
  view->leaseTimer = [[NSTimer timerWithTimeInterval:.05 target:view selector:@selector(expireLease:) userInfo:nil repeats:YES] retain];
  [[NSRunLoop mainRunLoop] addTimer:view->leaseTimer forMode:NSRunLoopCommonModes];
  const uintptr_t handle = next_handle++; views.emplace(handle, view); return handle;
}
bool SetBounds(ColossusOwnedPixels* view, colossus_cef_bounds rect) {
  if (!view.superview || rect.x < 0 || rect.y < 0 || rect.width < 1 || rect.height < 1 ||
      rect.width > 16384 || rect.height > 16384) return false;
  const auto y = view.superview.flipped ? rect.y : view.superview.bounds.size.height - rect.y - rect.height;
  view.frame = NSMakeRect(rect.x, y, rect.width, rect.height);
  return true;
}
bool ValidPixels(uint32_t width, uint32_t height, const uint8_t* pixels, size_t bytes) {
  return pixels && width && height && width <= 4096 && height <= 4096 &&
    uint64_t(width) * height * 4 == bytes && bytes <= COLOSSUS_CEF_MAX_FRAME_BYTES;
}
void CopyPixels(ColossusOwnedPixels* view, uint32_t width, uint32_t height,
    const uint8_t* pixels, size_t bytes) {
  view->pixels.assign(pixels, pixels + bytes); view->pixelWidth = width; view->pixelHeight = height;
  [view setNeedsDisplay:YES];
}
}
extern "C" uintptr_t colossus_presenter_create(uintptr_t parent, void* owner,
    colossus_presenter_input_fn input, colossus_presenter_focus_fn focus) {
  return Create(parent, owner, input, focus, false);
}
extern "C" uintptr_t colossus_presenter_snapshot_create(uintptr_t parent) {
  return Create(parent, nullptr, nullptr, nullptr, true);
}
extern "C" int32_t colossus_presenter_snapshot_show(uintptr_t handle, uint64_t epoch, uint32_t ttl,
    colossus_cef_bounds bounds, uint32_t width, uint32_t height, const uint8_t* pixels, size_t bytes) {
  if (![NSThread isMainThread]) return COLOSSUS_CEF_WRONG_THREAD;
  auto* view = Lookup(handle);
  if (!view || !view->snapshot || !colossus::SnapshotDisplayPulse(view->epoch, epoch, ttl))
    return COLOSSUS_CEF_DENIED;
  if (!view.window.visible || view.window.miniaturized || view.superview.hiddenOrHasHiddenAncestor) {
    colossus_presenter_visible(handle, 0); return COLOSSUS_CEF_DENIED;
  }
  if (!ValidPixels(width, height, pixels, bytes) || !SetBounds(view, bounds)) {
    colossus_presenter_visible(handle, 0); return COLOSSUS_CEF_INVALID;
  }
  view->epoch = epoch;
  view->deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(ttl);
  CopyPixels(view, width, height, pixels, bytes);
  [view setHidden:NO];
  return COLOSSUS_CEF_OK;
}
extern "C" int32_t colossus_presenter_bounds(uintptr_t handle, colossus_cef_bounds rect) {
  auto* view = Lookup(handle);
  return view && !view->snapshot && SetBounds(view, rect) ? COLOSSUS_CEF_OK : COLOSSUS_CEF_INVALID;
}
extern "C" int32_t colossus_presenter_frame(uintptr_t handle, uint32_t width, uint32_t height,
    const uint8_t* pixels, size_t bytes) {
  auto* view = Lookup(handle);
  if (!view || view->snapshot || !view->epoch || std::chrono::steady_clock::now() >= view->deadline ||
      !ValidPixels(width, height, pixels, bytes)) return COLOSSUS_CEF_INVALID;
  CopyPixels(view, width, height, pixels, bytes); return COLOSSUS_CEF_OK;
}
extern "C" int32_t colossus_presenter_visible(uintptr_t handle, int32_t visible) {
  if (![NSThread isMainThread]) return COLOSSUS_CEF_WRONG_THREAD;
  if (!Lookup(handle) && visible == 0 && handle && handle < next_handle) return COLOSSUS_CEF_OK;
  auto* view = Lookup(handle); if (!view || (visible != 0 && visible != 1)) return COLOSSUS_CEF_INVALID;
  if (visible && (view->snapshot || !view->epoch || std::chrono::steady_clock::now() >= view->deadline)) return COLOSSUS_CEF_DENIED;
  [view retain];
  if (!visible) {
    view->pixels.clear(); view->pixels.shrink_to_fit(); view->deadline = {}; view->lastModifiers = 0;
    [view setHidden:YES]; [view unmarkText]; [view sendFocus:NO];
  } else [view setHidden:NO];
  [view release]; return COLOSSUS_CEF_OK;
}
extern "C" int32_t colossus_presenter_destroy(uintptr_t handle) {
  if (![NSThread isMainThread]) return COLOSSUS_CEF_WRONG_THREAD;
  auto* view = Lookup(handle);
  if (!view) return handle && handle < next_handle ? COLOSSUS_CEF_OK : COLOSSUS_CEF_CLOSED;
  views.erase(handle); view->retired = YES; view->deadline = {}; [view->leaseTimer invalidate];
  [view->marked release]; view->marked = nil; [view removeFromSuperview]; [view release]; return COLOSSUS_CEF_OK;
}
extern "C" int32_t colossus_presenter_lease(uintptr_t handle, uint64_t epoch, uint32_t ttl) {
  auto* view = Lookup(handle);
  if (!view || view->snapshot || !epoch || !ttl || ttl > 1500 || epoch < view->epoch ||
      (epoch == view->epoch && std::chrono::steady_clock::now() >= view->deadline)) return COLOSSUS_CEF_DENIED;
  if (epoch != view->epoch) { [view->marked release]; view->marked = nil; view->lastModifiers = 0; }
  view->epoch = epoch; view->deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(ttl);
  return COLOSSUS_CEF_OK;
}
