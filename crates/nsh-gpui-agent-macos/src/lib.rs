//! macOS development-surface integration for NSH's gpui-agent.
//!
//! The kit's `dev` surface supplies the surface-open hook and platform
//! doors. Feature `dev-surface` is on by default for this platform crate;
//! turning it off leaves a no-op installer so applications can share one
//! code path with clean upstream NSH.

#![cfg(target_os = "macos")]

#[cfg(feature = "dev-surface")]
#[doc(hidden)]
pub mod dev_surface;
#[cfg(feature = "dev-surface")]
pub mod provenance;
#[cfg(feature = "dev-surface")]
mod strict;
#[cfg(feature = "dev-surface")]
mod synth;
#[cfg(feature = "dev-surface")]
mod text_input_probe;
#[cfg(feature = "dev-surface")]
mod text_menu;

#[cfg(all(feature = "dev-surface", feature = "gpui-agent"))]
#[cfg_attr(not(feature = "gpui-agent-server"), allow(dead_code, unused_imports))]
mod gpui_agent;

#[cfg(all(feature = "dev-surface", feature = "gpui-agent"))]
pub use ::gpui_agent::tree as ui_tree;
#[cfg(feature = "dev-surface")]
pub use dev_surface::*;
#[cfg(all(feature = "dev-surface", feature = "gpui-agent"))]
pub use gpui_agent::{SCREEN_CHANGED, UiAct};
#[cfg(feature = "dev-surface")]
pub use provenance::{Input, on_input};
#[cfg(feature = "dev-surface")]
#[doc(hidden)]
pub use strict::MacStrictNative;

/// Installs the development surface hook when the kit exposes one.
#[cfg(feature = "dev-surface")]
pub fn install() {
    dev_surface::install()
}

/// Clean upstream v0.8.0 has no surface hook to install.
#[cfg(not(feature = "dev-surface"))]
pub fn install() {}
