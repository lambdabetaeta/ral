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
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::egress::{Host, NetPolicy};
use ral_core::own::UserFile;
use ral_core::source::{SourceFile, SourceOrigin};
use ral_core::{Value, View, record};
use std::collections::BTreeSet;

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
    decode(
        &crate::config::evaluate_trusted(source, &origin, LABEL, |why, _| why.plain())?,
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

/// `value` decoded from its first-order data; a refusal opens with `where_`.
fn decode_data<T: Datum>(value: &Value, where_: &str) -> Result<T, String> {
    let data = FOValue::try_from(value).map_err(|why| {
        let field = match value.view() {
            View::Map(map) => map
                .iter()
                .find(|(_, held)| FOValue::try_from(*held).is_err()),
            _ => None,
        };
        let holder = field.map_or_else(|| "the value".into(), |(name, _)| format!("'{name}'"));
        format!(
            "{where_}: expected plain data, but {holder} holds {}",
            why.leaf
        )
    })?;
    T::decode(&data).map_err(|why| format!("{where_}: {why}"))
}

/// The policy's terminal map as written.
struct Written {
    hosts: Vec<String>,
    search: bool,
}

record!(Written {
    hosts: "hosts",
    search: "search",
});

/// Decode the policy's terminal map into a [`NetPolicy`]. An unrecognised key
/// is a hard error naming itself, never ignored — a policy that half-parses
/// binds nobody.
fn decode(value: &Value, display: &str) -> Result<NetPolicy, String> {
    let where_ = format!("{LABEL} {display}");
    let Written { hosts, search } = decode_data(value, &where_)?;
    let mut admitted = BTreeSet::new();
    for raw in &hosts {
        let host = Host::parse(raw).map_err(|e| format!("{where_}: {e}"))?;
        if !admitted.insert(host) {
            return Err(format!(
                "{where_}: '{raw}' is named twice in 'hosts' after lowercasing"
            ));
        }
    }
    Ok(NetPolicy {
        hosts: admitted.into_iter().collect(),
        search,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Evaluate and decode a policy the way [`load`] does.
    fn parse(source: &str) -> Result<NetPolicy, String> {
        let origin = SourceOrigin::named("<test:net-policy>");
        decode(
            &crate::config::evaluate_trusted(source.into(), &origin, LABEL, |why, _| why.plain())?,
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
                "return [hosts: [], search: { echo }]".into(),
                "'search' holds",
            ),
            (
                "return [hosts: [], search: true, extra: 'x']".into(),
                r#"unknown field "extra"; expected "hosts""#,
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
