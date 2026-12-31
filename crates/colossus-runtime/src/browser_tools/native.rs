//! Sealed application-native human admission. No wire DTO carries authority here.
mod allocation;
pub(super) mod driver;
mod expiry;
mod handoff;
mod identity;
pub(super) mod lifecycle;
#[cfg(any(
    windows,
    all(target_os = "macos", feature = "macos-browser-functional-preview")
))]
mod resume_watch;
pub(super) mod selection;
mod types;
mod watch;

pub(super) use types::NativeState;
pub use types::{
    NativeBrowserOpenRequest, RuntimeBrowserPresenter, RuntimeNativeBrowserAuthority,
    RuntimeNativeBrowserError, RuntimeNativeBrowserGranted, RuntimeNativeBrowserSession,
};

#[cfg(test)]
mod tests;
