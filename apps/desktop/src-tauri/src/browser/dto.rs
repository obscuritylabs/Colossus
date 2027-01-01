use colossus_native_browser::PageState;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BrowserTabDto {
    pub(crate) id: String,
    pub(crate) session_id: String,
    pub(crate) conversation_id: Option<String>,
    pub(crate) control: &'static str,
    pub(crate) completed_snapshot: bool,
    #[serde(flatten)]
    pub(crate) page: PageState,
    pub(crate) error: Option<String>,
    pub(crate) notice: Option<String>,
    pub(crate) popup_url: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BrowserSnapshotDto {
    pub(crate) available: bool,
    pub(crate) generation: u64,
    pub(crate) tabs: Vec<BrowserTabDto>,
    pub(crate) selected_tab_id: Option<String>,
    pub(crate) engine: BrowserEngineDto,
    pub(crate) diagnostics:
        std::collections::HashMap<String, super::diagnostics::BrowserDiagnostics>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BrowserEngineDto {
    pub(crate) kind: &'static str,
    pub(crate) preview: bool,
    pub(crate) ready: bool,
    pub(crate) message: Option<String>,
    pub(crate) agent_control_available: bool,
}

impl BrowserEngineDto {
    pub(super) fn current() -> Self {
        #[cfg(feature = "embedded-chromium-preview")]
        {
            let status = colossus_native_browser::chromium::readiness();
            Self {
                kind: "embedded_chromium",
                preview: true,
                ready: status.is_ok(),
                message: status.err().map(|error| error.to_string()),
                agent_control_available: false,
            }
        }
        #[cfg(any(
            feature = "macos-contained-browser-diagnostic",
            feature = "windows-browser-development",
            feature = "macos-browser-functional-preview",
            feature = "windows-browser-functional-preview"
        ))]
        {
            let ready = colossus_native_browser::contained::native_presentation_available();
            Self {
                kind: if cfg!(any(
                    feature = "macos-browser-functional-preview",
                    feature = "windows-browser-functional-preview"
                )) {
                    "owned_chromium_functional_preview"
                } else if cfg!(feature = "windows-browser-development") {
                    "owned_chromium"
                } else {
                    "contained_chromium"
                },
                preview: !cfg!(feature = "windows-browser-development"),
                ready,
                message: (!ready).then(|| {
                    if cfg!(feature = "macos-browser-functional-preview") {
                        "The built-in browser requires Apple silicon and macOS 14 or later.".into()
                    } else {
                        "The native pixel adapter is unavailable.".into()
                    }
                }),
                agent_control_available: false,
            }
        }
        #[cfg(not(any(
            feature = "embedded-chromium-preview",
            feature = "macos-contained-browser-diagnostic",
            feature = "windows-browser-development",
            feature = "macos-browser-functional-preview",
            feature = "windows-browser-functional-preview"
        )))]
        Self {
            kind: if cfg!(windows) {
                "webview2"
            } else if cfg!(target_os = "macos") {
                "webkit"
            } else {
                "unavailable"
            },
            preview: true,
            ready: cfg!(windows) || cfg!(all(feature = "browser-preview", target_os = "macos")),
            message: None,
            agent_control_available: false,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct BrowserRequest {
    pub(crate) generation: u64,
    pub(crate) action: BrowserAction,
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum BrowserAction {
    New {
        url: String,
        #[serde(default)]
        conversation_id: Option<String>,
    },
    Handoff {
        tab_id: String,
        run_id: String,
    },
    Navigate {
        tab_id: String,
        url: String,
    },
    Select {
        tab_id: String,
    },
    Close {
        tab_id: String,
    },
    Back {
        tab_id: String,
    },
    Forward {
        tab_id: String,
    },
    Reload {
        tab_id: String,
    },
    Stop {
        tab_id: String,
    },
    OpenExternal {
        tab_id: String,
    },
    OpenPopup {
        tab_id: String,
    },
    DismissNotice {
        tab_id: String,
    },
    Clear,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct BrowserRect {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct BrowserViewportRequest {
    pub(crate) generation: u64,
    pub(crate) tab_id: Option<String>,
    pub(crate) rect: Option<BrowserRect>,
}

#[cfg(all(
    test,
    any(
        feature = "macos-browser-functional-preview",
        feature = "windows-browser-functional-preview"
    )
))]
mod functional_preview_tests {
    use super::BrowserEngineDto;

    #[test]
    fn functional_preview_does_not_claim_production_or_an_attached_agent() {
        let engine = BrowserEngineDto::current();
        assert_eq!(engine.kind, "owned_chromium_functional_preview");
        assert!(engine.preview);
        let available = colossus_native_browser::contained::native_presentation_available();
        assert_eq!(engine.ready, available);
        assert_eq!(engine.message.is_none(), available);
        #[cfg(feature = "windows-browser-functional-preview")]
        assert!(available);
        if !available && cfg!(feature = "macos-browser-functional-preview") {
            assert!(engine.message.as_deref().unwrap().contains("macOS 14"));
        }
        assert!(!engine.agent_control_available);
    }
}
