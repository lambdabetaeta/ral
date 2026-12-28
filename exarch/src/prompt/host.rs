//! Format [`ral_core::host`]'s probes into the markdown snapshot opening
//! exarch's `Host` section — host truths.
//!
//! That is why synod, whose agent lives in a guest VM where none hold,
//! composes its own section instead.

use crate::site::{Silent, site};
use std::path::Path;

/// Markdown list: `os`, `cwd`, `user`, `home`, `exarch logs`.
///
/// An empty probe drops its line rather than erroring, so bare and exotic
/// hosts still yield a well-formed prompt.  A host with no state directory
/// has no `exarch logs` to name.
pub fn snapshot(cwd: &Path, exarch_state: Option<&Path>) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(out, "- os: {}", os_line());
    let _ = writeln!(out, "- cwd: {}", ral_core::path::shown(cwd));
    if let Some(user) = site!(Silent::HostSection, ral_core::host::user()) {
        let _ = writeln!(out, "- user: {user}");
    }
    if let Some(home) = site!(Silent::HostSection, ral_core::host::home()) {
        let _ = writeln!(out, "- home: {}", ral_core::path::shown(home));
    }
    if let Some(state) = exarch_state {
        let _ = writeln!(out, "- exarch logs: {}", ral_core::path::shown(state));
    }
    out
}

/// `Ubuntu 24.04 [64-bit] (jammy, x86_64)` — `os_info`'s `ViewEvent`, which
/// knows a version std's target constants cannot, plus the fields it omits.
fn os_line() -> String {
    let info = os_info::get();
    let mut extras = Vec::new();
    if let Some(c) = info.codename() {
        extras.push(c.to_string());
    }
    if let Some(a) = info.architecture() {
        extras.push(a.to_string());
    }
    if extras.is_empty() {
        info.to_string()
    } else {
        format!("{info} ({})", extras.join(", "))
    }
}

/// Local date, time and timezone; `None` if the format cannot render.
pub(crate) fn now() -> Option<String> {
    jiff::fmt::strtime::format("%Y-%m-%d %H:%M:%S %Z", &jiff::Zoned::now()).ok()
}
