//! The failure messages of the agent's actions, worded as `nsh test`'s
//! agent words them (`nsh-testing`'s `failure` module), so a client sees
//! the same text from both.

/// No `what` (`"view"`, `"pressable view"`, `"input"`, ...) matches
/// `selector`.
pub(crate) fn not_found(what: &str, selector: impl std::fmt::Display) -> String {
    format!("no {what} matches `{selector}`")
}

/// The `what` `selector` names takes no step: it is disabled.
pub(crate) fn disabled(selector: impl std::fmt::Display, what: &str) -> String {
    if what == "scroll view" {
        format!("`{selector}` does not scroll: the user cannot scroll it (`scrollable` is false)")
    } else {
        format!("`{selector}` is disabled")
    }
}
