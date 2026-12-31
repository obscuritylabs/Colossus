#ifndef COLOSSUS_BROWSER_PRESENTER_H
#define COLOSSUS_BROWSER_PRESENTER_H
#include "colossus_cef_presentation.h"
#ifdef __cplusplus
extern "C" {
#endif
/* Trusted native presenter owns monotonic opaque identities and borrows callbacks
 * until destruction acknowledgement; OS handle/pointer reuse cannot redirect them.
 * Neither renderer nor model supplies the parent, owner, callback or pixels.
 * Every API requires the create thread; presented BGRA bytes are copied.
 * For Mac KEY_DOWN/KEY_UP only, the high byte of key_code holds NSEvent.keyCode
 * plus one (0 is reserved for legacy virtual-key-only input). The low byte is
 * the Windows virtual key. Printable text and IME commits travel separately.
 */
typedef void (*colossus_presenter_input_fn)(void* owner, const colossus_cef_input* input);
typedef void (*colossus_presenter_focus_fn)(void* owner, int32_t focused);
uintptr_t colossus_presenter_create(uintptr_t parent, void* owner,
  colossus_presenter_input_fn input, colossus_presenter_focus_fn focus);
#if defined(_WIN32) || defined(__APPLE__)
/* Static completed image: hidden at creation, never focusable and has no input
 * callbacks or browser host. The monotonic epoch below is only a local display
 * heartbeat, bounded to 1500 ms. It cannot renew any Core/browser authority.
 */
uintptr_t colossus_presenter_snapshot_create(uintptr_t parent);
int32_t colossus_presenter_snapshot_show(uintptr_t view, uint64_t epoch, uint32_t display_ms,
  colossus_cef_bounds bounds, uint32_t width, uint32_t height, const uint8_t* bgra, size_t bytes);
#endif
int32_t colossus_presenter_bounds(uintptr_t view, colossus_cef_bounds bounds);
/* Monotonic native epoch; expired/hidden epochs cannot be renewed. Native OS
 * timer clears cached pixels/focus after1500ms independent of new frame arrival.
 */
int32_t colossus_presenter_lease(uintptr_t view, uint64_t epoch, uint32_t lease_ms);
int32_t colossus_presenter_frame(uintptr_t view, uint32_t width, uint32_t height,
  const uint8_t* bgra, size_t bytes);
int32_t colossus_presenter_visible(uintptr_t view, int32_t visible);
int32_t colossus_presenter_destroy(uintptr_t view);
#if defined(__APPLE__) && !defined(NDEBUG)
/* Source-only Desktop acceptance requests activation for its own parent view.
 * The separate fixed-bit state query must observe NSApp active and that window
 * key; an activation request alone never passes acceptance. Main thread only.
 */
int32_t colossus_presenter_acceptance_activate_parent(uintptr_t parent);
int32_t colossus_presenter_acceptance_focus_state(uintptr_t parent, uint32_t* flags);
int32_t colossus_presenter_acceptance_hidden(uintptr_t view);
#endif
#ifdef __cplusplus
}
#endif
#endif
