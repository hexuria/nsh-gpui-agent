//! Opt-in GPUI-agent Web sessions for a binary built on the NSH CLI.

#[cfg(feature = "dev-surface")]
mod cdp;
#[cfg(feature = "dev-surface")]
mod pairing;
#[cfg(feature = "dev-surface")]
mod synth;
#[cfg(feature = "dev-surface")]
mod tab_native;
#[cfg(feature = "dev-surface")]
mod ui;
#[cfg(feature = "dev-surface")]
mod web_agent;
#[cfg(feature = "dev-surface")]
mod web_native;

/// Runs the NSH CLI with opt-in Web automation support.
#[cfg(feature = "dev-surface")]
pub fn main() -> std::process::ExitCode {
    if let Err(error) = web_agent::config() {
        eprintln!("error: {error:#}");
        return std::process::ExitCode::FAILURE;
    }
    if nsh_cli::set_web_session_hook(attach).is_err() {
        eprintln!("error: a web session hook is already installed");
        return std::process::ExitCode::FAILURE;
    }
    nsh_cli::main()
}

#[cfg(feature = "dev-surface")]
fn attach(session: &nsh_cli::WebSession<'_>) -> anyhow::Result<Option<Box<dyn std::any::Any>>> {
    let Some((addr, token)) = web_agent::config()? else {
        return Ok(None);
    };
    anyhow::ensure!(
        !session.rust_root,
        "GPUI_AGENT=1 is not available for a Rust web root"
    );
    Ok(Some(Box::new(web_agent::start(
        session.server.clone(),
        session.name,
        addr,
        token,
        web_agent::tab_mode(),
    )?)))
}

/// Web automation is gated off in this pass. Upstream's own web tests drive
/// the browser through CDP, but this crate still needs a direct-CDP host
/// rewrite; clean upstream v0.8.0 exposes no nsh-cli library/WebSession hook
/// or `TestStep::Page` route into the page player.
#[cfg(not(feature = "dev-surface"))]
pub fn main() -> std::process::ExitCode {
    eprintln!(
        "nsh-agent-web: upstream nsh 0.8.0 has no nsh-cli library/WebSession hook and no TestStep::Page; web automation is gated off pending hexuria/nsh-gpui-agent#47, the direct-CDP host rewrite"
    );
    std::process::ExitCode::FAILURE
}
