#include "host_internal.h"
#include <cmath>
#include <limits>
#if defined(OS_WIN) || defined(COLOSSUS_CEF_MAC_FUNCTIONAL_PREVIEW)
#include "colossus_cef_presentation.h"
#endif
#if defined(OS_WIN) || defined(COLOSSUS_CEF_MAC_FUNCTIONAL_PREVIEW)
extern "C" int32_t colossus_cef_automation_pointer_reset(colossus_cef_tab tab,
    uint64_t generation, uint64_t document, double x, double y, uint32_t button) {
  colossus::Tab* browser = nullptr;
  const auto status = colossus::Resolve(tab,generation,&browser);
  if (status) return status;
  uint64_t current = 0;
  if (colossus_cef_presentation_document(tab,generation,&current) || current!=document ||
      button>2 || !std::isfinite(x) || !std::isfinite(y) || x<0 || y<0 || x>4096 || y>4096)
    return COLOSSUS_CEF_DENIED;
  auto host = browser->browser->GetHost();
  CefMouseEvent mouse; mouse.x=static_cast<int>(x); mouse.y=static_cast<int>(y);
  host->SendMouseClickEvent(mouse,static_cast<cef_mouse_button_type_t>(button),true,1);
  host->ExecuteDevToolsMethod(std::numeric_limits<int32_t>::max()-2,"Input.cancelDragging",nullptr);
  auto params=CefDictionaryValue::Create(); params->SetBool("enabled",false);
  host->ExecuteDevToolsMethod(std::numeric_limits<int32_t>::max()-1,"Input.setInterceptDrags",params);
  return COLOSSUS_CEF_OK;
}
#endif
#include "include/wrapper/cef_helpers.h"
#include <cstring>
#include <limits>

extern "C" int32_t colossus_cef_create(colossus_cef_tab tab, uint64_t generation,
  uint64_t context_id, uintptr_t parent, colossus_cef_bounds bounds, const char* url) {
  using namespace colossus;
  if (!initialized) return COLOSSUS_CEF_UNAVAILABLE;
  if (!CefCurrentlyOn(TID_UI)) return COLOSSUS_CEF_WRONG_THREAD;
  if (!tab || !generation || !context_id || !url || strnlen(url, 8193) > 8192 ||
      !ValidBounds(bounds) || tabs.size() >= 8)
    return COLOSSUS_CEF_INVALID;
  if (tabs.count(tab)) return COLOSSUS_CEF_BUSY;
  if (!Allow(tab, generation, url, true)) return COLOSSUS_CEF_DENIED;
  if (!headless && !parent) return COLOSSUS_CEF_INVALID;
  if (headless && parent) return COLOSSUS_CEF_INVALID;
#if defined(OS_WIN)
  if (!headless) {
    DWORD parent_process = 0;
    if (!GetWindowThreadProcessId(reinterpret_cast<HWND>(parent), &parent_process) ||
        parent_process != GetCurrentProcessId()) return COLOSSUS_CEF_DENIED;
  }
#endif
  auto& context = contexts[context_id];
  if (!context) {
    std::string cache_path;
    const auto profile_status = ProfileContext(context_id, &cache_path);
    if (profile_status) { contexts.erase(context_id); return profile_status; }
    CefRequestContextSettings settings;
    if (!cache_path.empty()) {
      CefString(&settings.cache_path) = cache_path;
      settings.persist_session_cookies = true;
    }
    context = CefRequestContext::CreateContext(settings, MakeContextBoundary());
    // A null context must never silently fall back to the global browser store.
    if (!context) { contexts.erase(context_id); return COLOSSUS_CEF_UNAVAILABLE; }
  }
  auto client = MakeClient(tab, generation, bounds);
  tabs.emplace(tab, Tab{generation, context_id, nullptr, client, nullptr, false});
  CefWindowInfo window;
  auto child_bounds = PlatformChildBounds(parent, bounds);
#if defined(OS_LINUX)
  window.SetAsChild(static_cast<CefWindowHandle>(parent), CefRect(child_bounds.x, child_bounds.y, child_bounds.width, child_bounds.height));
#else
  window.SetAsChild(reinterpret_cast<CefWindowHandle>(parent), CefRect(child_bounds.x, child_bounds.y, child_bounds.width, child_bounds.height));
#endif
#if defined(OS_WIN)
  window.style &= ~WS_VISIBLE;
#elif defined(OS_MAC)
  window.hidden = true;
#endif
  if (headless) window.SetAsWindowless(0);
  window.runtime_style = CEF_RUNTIME_STYLE_ALLOY;
  CefBrowserSettings settings;
  settings.webgl = STATE_DISABLED;
  // Offscreen CEF interprets zero alpha as transparent painting. Owned browser
  // pages use the ordinary opaque canvas even when HTML omits a background.
  settings.background_color = CefColorSetARGB(255, 255, 255, 255);
  if (!CefBrowserHost::CreateBrowser(window, client, url, settings, nullptr, context)) {
    tabs.erase(tab); bool used = false;
    for (const auto& entry : tabs) used |= entry.second.context_id == context_id;
    if (!used) contexts.erase(context_id);
    return COLOSSUS_CEF_UNAVAILABLE;
  }
  return COLOSSUS_CEF_OK;
}

extern "C" int32_t colossus_cef_navigate(colossus_cef_tab tab, uint64_t generation, const char* url) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (status) return status;
  if (!url || strnlen(url, 8193) > 8192) return COLOSSUS_CEF_INVALID;
  if (!colossus::Allow(tab, generation, url, true)) return COLOSSUS_CEF_DENIED;
  colossus::CancelIdentity(tab, *t);
  t->browser->GetMainFrame()->LoadURL(url); return COLOSSUS_CEF_OK;
}
extern "C" int32_t colossus_cef_control(colossus_cef_tab tab, uint64_t generation, uint32_t action) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (status) return status;
  if (action >= COLOSSUS_CEF_BACK && action <= COLOSSUS_CEF_STOP)
    colossus::CancelIdentity(tab, *t);
  switch (action) {
    case COLOSSUS_CEF_BACK: t->browser->GoBack(); break;
    case COLOSSUS_CEF_FORWARD: t->browser->GoForward(); break;
    case COLOSSUS_CEF_RELOAD: t->browser->Reload(); break;
    case COLOSSUS_CEF_STOP: t->browser->StopLoad(); break;
    default: return COLOSSUS_CEF_INVALID;
  }
  return COLOSSUS_CEF_OK;
}
extern "C" int32_t colossus_cef_inspect(colossus_cef_tab tab, uint64_t generation) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (!status) colossus::State(tab);
  return status;
}
extern "C" int32_t colossus_cef_bounds_set(colossus_cef_tab tab, uint64_t generation, colossus_cef_bounds bounds) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (status) return status;
  if (!colossus::ValidBounds(bounds)) return COLOSSUS_CEF_INVALID;
  if (colossus::headless) return COLOSSUS_CEF_UNAVAILABLE;
  return colossus::PlatformBounds(t->browser->GetHost()->GetWindowHandle(), bounds);
}
extern "C" int32_t colossus_cef_visible(colossus_cef_tab tab, uint64_t generation, int32_t visible) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (status) return status;
  if (colossus::headless) return COLOSSUS_CEF_UNAVAILABLE;
  if (!visible) t->browser->GetHost()->SetFocus(false);
  status = colossus::PlatformVisible(t->browser->GetHost()->GetWindowHandle(), visible != 0);
  t->visible = !status && visible;
  return status;
}
extern "C" int32_t colossus_cef_focus(colossus_cef_tab tab, uint64_t generation) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (!status && !t->visible) return COLOSSUS_CEF_DENIED;
  if (!status) t->browser->GetHost()->SetFocus(true);
  return status;
}
#if defined(OS_WIN) || defined(COLOSSUS_CEF_MAC_FUNCTIONAL_PREVIEW)
// Internal agent input remains usable after the human viewer has been fenced
// or detached. This activates only an offscreen CEF widget; it does not renew
// a presentation lease, expose a window, or admit any human input message.
extern "C" int32_t colossus_cef_automation_activate(colossus_cef_tab tab,
    uint64_t generation, uint64_t document) {
  colossus::Tab* t;
  auto status = colossus::Resolve(tab, generation, &t);
  if (status) return status;
  if (!colossus::headless) return COLOSSUS_CEF_DENIED;
  uint64_t actual = 0;
  status = colossus_cef_presentation_document(tab, generation, &actual);
  if (status || actual != document) return status ? status : COLOSSUS_CEF_DENIED;
  t->automation_focus = true;
  t->browser->GetHost()->WasHidden(false);
  t->browser->GetHost()->SetFocus(true);
  return COLOSSUS_CEF_OK;
}
#endif
extern "C" int32_t colossus_cef_close(colossus_cef_tab tab, uint64_t generation) {
  using namespace colossus;
  if (!initialized) return COLOSSUS_CEF_UNAVAILABLE;
  if (!CefCurrentlyOn(TID_UI)) return COLOSSUS_CEF_WRONG_THREAD;
  auto it = tabs.find(tab);
  if (it == tabs.end() || it->second.generation != generation) return COLOSSUS_CEF_CLOSED;
  it->second.closing = true;
  CancelIdentity(tab, it->second);
  if (it->second.browser) it->second.browser->GetHost()->CloseBrowser(true);
  // Pending CreateBrowser is cancelled in OnAfterCreated and acknowledged closed.
  return COLOSSUS_CEF_OK;
}
extern "C" int32_t colossus_cef_select_identity(colossus_cef_tab tab,
  uint64_t generation, uint64_t request_id, int32_t candidate_index) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (status) return status;
  if (!request_id || t->identity_request != request_id || !t->identity_callback)
    return COLOSSUS_CEF_CLOSED;
  if (std::chrono::steady_clock::now() >= t->identity_deadline) {
    colossus::CancelIdentity(tab, *t); return COLOSSUS_CEF_CLOSED;
  }
  if (candidate_index < -1 || (candidate_index >= 0 &&
      size_t(candidate_index) >= t->identity_candidates.size())) return COLOSSUS_CEF_INVALID;
  auto callback = t->identity_callback;
  auto certificate = candidate_index >= 0 ? t->identity_candidates[candidate_index] : nullptr;
  t->identity_callback = nullptr; t->identity_candidates.clear(); t->identity_request = 0;
  // Consume the exact pending review before invoking Chromium's native key use.
  callback->Select(certificate);
  return COLOSSUS_CEF_OK;
}
extern "C" int32_t colossus_cef_devtools(colossus_cef_tab tab, uint64_t generation,
  int32_t command, const char* method, const uint8_t* params, size_t size) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (status) return status;
  if (command <= 0 || command == std::numeric_limits<int32_t>::max() ||
      !method || strnlen(method, 257) > 256 ||
      !params || !size || size > COLOSSUS_CEF_MAX_PROTOCOL_BYTES) return COLOSSUS_CEF_INVALID;
  auto parsed = CefParseJSON(params, size, JSON_PARSER_RFC);
  if (!parsed || parsed->GetType() != VTYPE_DICTIONARY) return COLOSSUS_CEF_INVALID;
  if (!t->browser->GetHost()->ExecuteDevToolsMethod(command, method, parsed->GetDictionary()))
    return COLOSSUS_CEF_UNAVAILABLE;
  return COLOSSUS_CEF_OK;
}

extern "C" int32_t colossus_cef_acceptance_probe(colossus_cef_tab tab, uint64_t generation) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (status) return status;
#if !defined(OS_MAC) && !defined(OS_WIN)
  return COLOSSUS_CEF_UNAVAILABLE;
#else
  if (t->acceptance_probe_pending) return COLOSSUS_CEF_BUSY;
  auto params = CefDictionaryValue::Create();
  params->SetString("format", "png");
  params->SetBool("captureBeyondViewport", false);
  t->acceptance_probe_pending = true;
  if (!t->browser->GetHost()->ExecuteDevToolsMethod(std::numeric_limits<int32_t>::max(),
                                                    "Page.captureScreenshot", params)) {
    t->acceptance_probe_pending = false;
    return COLOSSUS_CEF_UNAVAILABLE;
  }
  return COLOSSUS_CEF_OK;
#endif
}

extern "C" int32_t colossus_cef_acceptance_activate(colossus_cef_tab tab, uint64_t generation) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (status) return status;
#if defined(OS_MAC) || defined(OS_WIN)
  return colossus::PlatformAcceptanceActivate(t->browser->GetHost()->GetWindowHandle());
#else
  return COLOSSUS_CEF_UNAVAILABLE;
#endif
}

extern "C" int32_t colossus_cef_acceptance_terminate(colossus_cef_tab tab, uint64_t generation) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (status) return status;
#if defined(OS_MAC) || defined(OS_WIN)
  return colossus::PlatformAcceptanceTerminate(t->browser->GetHost()->GetWindowHandle());
#else
  return COLOSSUS_CEF_UNAVAILABLE;
#endif
}

#if defined(OS_WIN)
extern "C" int32_t colossus_cef_acceptance_input(colossus_cef_tab tab, uint64_t generation) {
  colossus::Tab* t; auto status = colossus::Resolve(tab, generation, &t);
  if (status) return status;
  return colossus::PlatformAcceptanceInput(t->browser->GetHost()->GetWindowHandle());
}
#endif
