//! Android support for the GPUI-agent plug: a load-time surface hook, the
//! runtime Java bridge and the platform's strict native driver.

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
mod native;

use nsh_core::prelude::*;

/// The crate's UI set entry. Registering it in an app keeps this crate in
/// the generated Android library; the constructor below installs the hook
/// when that library is loaded.
#[native_module("gpui-agent/android")]
fn native(_registry: &mut Registry) {
    #[cfg(target_os = "android")]
    android::register();
}

/// Installs the surface hook as the shared library is loaded. Waiting for
/// the native-module entry is too late: the development host asks its hook
/// before it builds the session that enumerates UI sets. Registration is
/// idempotent: the later native-module entry sees the hook already installed
/// and does not replace it.
#[cfg(all(target_os = "android", feature = "dev-surface"))]
#[used]
#[unsafe(link_section = ".init_array")]
static INSTALL_SURFACE_HOOK: extern "C" fn() = {
    extern "C" fn install() {
        android::register();
    }
    install
};
