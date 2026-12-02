//! macOS development-surface integration for NSH's gpui-agent.
//!
//! Clean upstream NSH v0.8.0 does not expose the surface hook or the macOS
//! platform internals this crate used. The full integration is therefore
//! compiled only with feature `dev-surface`, as the contract for the kit's
//! development-surface patch. Without that feature [`install`] is a no-op so
//! applications can share one code path while the plug still builds.

#![cfg(target_os = "macos")]

#[cfg(feature = "dev-surface")]
mod dev_surface;

#[cfg(feature = "dev-surface")]
pub use dev_surface::*;

/// Installs the development surface hook when the kit exposes one.
#[cfg(feature = "dev-surface")]
pub fn install() {
    dev_surface::install()
}

/// Clean upstream v0.8.0 has no surface hook to install.
#[cfg(not(feature = "dev-surface"))]
pub fn install() {}
