//! The network policy: which public DNS names a guest's CONNECT
//! tunnel may reach, on port 443. `netgate` enforces it; this module only
//! says what it is.
//!
//! A destination allowlist, not an information-flow policy: an admitted host
//! receives whatever the guest sends once the tunnel is open. On Unix, read
//! from the fixed system path `/etc/exarch`, never a per-user one; Windows has
//! no override and uses the embedded policy. Evaluated under the same
//! no-authority grant as [`crate::config::load_declared`].

use crate::policy::Profile;
use ral_core::egress::{Host, NetPolicy};
use ral_core::own::UserFile;
use ral_core::source::{SourceFile, SourceOrigin};
use ral_core::{Value, View};

const DEFAULT_POLICY_RAL: &str = include_str!("net_policy/default-policy.ral");

/// Error-message prefix, handed to `crate::config`'s shared load helpers.
const LABEL: &str = "network policy";

/// The policy of a session under `profile`: `confined` is offline, so it admits
/// nothing; every other profile admits what [`load`] reads.
///
/// # Errors
/// [`load`]'s, for every profile but `confined`.
pub fn for_profile(profile: Profile) -> Result<NetPolicy, String> {
    if profile.offline() {
        Ok(NetPolicy::offline())
    } else {
        load()
    }
}

/// Load the policy: the machine policy if present, else the embedded default.
///
/// # Errors
/// Returns `Err` if the machine policy is present but unreadable, if
/// evaluating it raises, or if its terminal map fails to decode.
pub fn load() -> Result<NetPolicy, String> {
    let (source, origin) = machine_policy()?.unwrap_or_else(|| {
        (
            DEFAULT_POLICY_RAL.to_string(),
            SourceOrigin::named("<built-in:net-policy>"),
        )
    });
    let source = ral_core::source::normalize_source_text(source);
    let cwd = ral_core::host::cwd()
        .ok_or_else(|| format!("{LABEL} cannot load: the working directory is unavailable"))?;
    let mut shell = ral_core::HostSurface::default()
        .shell(ral_core::io::terminal::TerminalState::default(), cwd)
        .map_err(|e| e.with_context(format!("{LABEL} cannot load")).plain())?;
    decode(
        &crate::config::evaluate_no_authority(&mut shell, &source, &origin, LABEL)?,
        &origin.to_string(),
    )
}

/// Where the machine policy lives: a system place, since the sandboxed guest
/// writes only cwd and scratch. None off Unix, where `/etc` is drive-relative
/// and unowned.
const MACHINE_POLICY: Option<(&str, &str)> = if cfg!(unix) {
    Some(("/etc/exarch", "net-policy.ral"))
} else {
    None
};

/// The machine policy, if one is trusted here and present.
fn machine_policy() -> Result<Option<(String, SourceOrigin)>, String> {
    let Some((dir, name)) = MACHINE_POLICY else {
        return Ok(None);
    };
    let file = UserFile::fixed(dir, name);
    crate::config::read_optional_file(&file, LABEL)?
        .map(|text| {
            SourceFile::new(file.path())
                .map(|f| (text, SourceOrigin::File(f)))
                .map_err(|e| format!("{LABEL} {e}"))
        })
        .transpose()
}

/// Decode the policy's terminal map into a [`NetPolicy`]. An unrecognised key
/// is a hard error naming itself, never ignored — a policy that half-parses
/// binds nobody.
fn decode(value: &Value, display: &str) -> Result<NetPolicy, String> {
    let View::Map(map) = value.view() else {
        return Err(format!(
            "network policy {display}: expected a map [hosts: [...], search: ...], got {}",
            value.type_name()
        ));
    };
    for key in map.keys() {
        match key {
            "hosts" | "search" => {}
            "read" | "write" => {
                return Err(format!(
                    "network policy {display}: '{key}' is retired; name every admitted host \
                     in 'hosts'; this gate no longer judges HTTP methods"
                ));
            }
            "max-bytes" => {
                return Err(format!(
                    "network policy {display}: 'max-bytes' is retired; this gate no longer \
                     bounds response size"
                ));
            }
            "rate-per-minute" => {
                return Err(format!(
                    "network policy {display}: 'rate-per-minute' is retired; this gate no \
                     longer meters requests"
                ));
            }
            _ => {
                return Err(format!(
                    "network policy {display}: unknown key '{key}'; expected hosts, search"
                ));
            }
        }
    }
    let hosts_field = map.get("hosts");
    let raw_hosts = match hosts_field {
        Some(value) => match value.view() {
            View::List(items) => items,
            _ => {
                return Err(format!(
                    "network policy {display}: 'hosts' must be a list of strings, got {}",
                    value.type_name()
                ));
            }
        },
        None => return Err(format!("network policy {display}: missing 'hosts'")),
    };
    let mut hosts = std::collections::HashSet::with_capacity(raw_hosts.len());
    for v in raw_hosts.iter() {
        let View::String(raw) = v.view() else {
            return Err(format!(
                "network policy {display}: 'hosts' entries must be strings, got {}",
                v.type_name()
            ));
        };
        let host = Host::parse(raw).map_err(|e| format!("network policy {display}: {e}"))?;
        if !hosts.insert(host) {
            return Err(format!(
                "network policy {display}: '{raw}' is named twice in 'hosts' after lowercasing"
            ));
        }
    }
    let search = match map.get("search") {
        Some(value) => match value.view() {
            View::Bool(b) => b,
            _ => {
                return Err(format!(
                    "network policy {display}: 'search' must be a Bool, got {}",
                    value.type_name()
                ));
            }
        },
        None => return Err(format!("network policy {display}: missing 'search'")),
    };
    Ok(NetPolicy { hosts, search })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Evaluate and decode a policy the way [`load`] does; `config.rs` mirrors this.
    fn parse(source: &str) -> Result<NetPolicy, String> {
        let mut shell = ral_core::test_helper::core_shell();
        let source = ral_core::source::normalize_source_text(source.to_string());
        decode(
            &crate::config::evaluate_no_authority(
                &mut shell,
                &source,
                &SourceOrigin::named("<test:net-policy>"),
                LABEL,
            )?,
            "<test:net-policy>",
        )
    }

    fn hosts_policy(hosts: &[&str]) -> String {
        let hosts = hosts
            .iter()
            .map(|h| format!("'{h}'"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("return [hosts: [{hosts}], search: true]")
    }

    #[test]
    fn a_host_admits_itself_alone_in_any_case() {
        let policy = parse(&hosts_policy(&["PyPI.org"])).unwrap();
        assert!(policy.admits(&Host::parse("pypi.org").unwrap()));
        assert!(!policy.admits(&Host::parse("evil.pypi.org").unwrap()));
    }

    #[test]
    fn a_malformed_policy_is_refused() {
        let hosts = |hosts: &str| format!("return [hosts: [{hosts}], search: true]");
        for (source, refusal) in [
            (hosts("'pypi.org', 'PyPI.org'"), "named twice"),
            (hosts("'*.example.com'"), "*.example.com"),
            (hosts("'example.com:443'"), "example.com:443"),
            (hosts("''"), ""),
            // One entry alone: beside a string it would be a type error.
            (hosts("1"), ""),
            ("return [hosts: ['a.example']]".into(), "search"),
            (
                "return [hosts: [], search: true, extra: 'x']".into(),
                "unknown key 'extra'",
            ),
        ] {
            let error = parse(&source).unwrap_err();
            assert!(error.contains(refusal), "{source}: {error}");
        }
    }

    #[test]
    fn the_built_in_policy_parses_and_admits_ports_ubuntu_com() {
        let policy = parse(DEFAULT_POLICY_RAL).unwrap();
        assert!(policy.admits(&Host::parse("ports.ubuntu.com").unwrap()));
        assert!(policy.search);
    }

    #[test]
    fn a_confined_session_admits_no_host_and_no_search() {
        let policy = for_profile(Profile::Confined).unwrap();
        assert!(policy.hosts.is_empty());
        assert!(!policy.search);
    }
}
