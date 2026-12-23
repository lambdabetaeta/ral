//! The CONNECT destination policy, and the interface of the gate that
//! enforces it.

use std::collections::BTreeSet;
use std::io;
use std::net::TcpListener;

/// An exact, lowercase ASCII DNS name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Host(String);

impl Host {
    /// Lowercase an ASCII DNS name. Reject wildcards and IP literals.
    ///
    /// # Errors
    /// Returns `Err` naming what was wrong with `raw`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() {
            return Err("a host name must not be empty".to_string());
        }
        if !raw.is_ascii() {
            return Err(format!("'{raw}' is not ASCII"));
        }
        if raw.starts_with('[') || raw.parse::<std::net::IpAddr>().is_ok() {
            return Err(format!("'{raw}' is an IP literal, not a host name"));
        }
        if raw.contains([':', '/', '@']) || raw.contains(char::is_whitespace) {
            return Err(format!(
                "'{raw}' contains a character that has no place in a bare host name"
            ));
        }
        if raw.bytes().any(|b| b.is_ascii_control()) {
            return Err(format!("'{raw}' contains a control byte"));
        }
        if raw.contains('*') {
            return Err(format!("'{raw}' is a wildcard, which this policy refuses"));
        }
        if raw.ends_with('.') {
            return Err(format!(
                "'{raw}' has a trailing dot, which this policy refuses"
            ));
        }
        let lower = raw.to_ascii_lowercase();
        if lower.len() > 253 {
            return Err(format!("'{raw}' is over 253 bytes long"));
        }
        for label in lower.split('.') {
            if label.is_empty() {
                return Err(format!("'{raw}' has an empty label"));
            }
            if label.len() > 63 {
                return Err(format!("'{raw}' has a label over 63 bytes long"));
            }
            if label.starts_with('-') || label.ends_with('-') {
                return Err(format!("'{raw}' has a label starting or ending with '-'"));
            }
            if label.contains('_') {
                return Err(format!("'{raw}' has a label with an underscore"));
            }
            if !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                return Err(format!(
                    "'{raw}' has a label with a character outside [a-z0-9-]"
                ));
            }
        }
        Ok(Self(lower))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A set of hosts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hosts(BTreeSet<Host>);

impl Hosts {
    #[must_use]
    pub fn contains(&self, host: &Host) -> bool {
        self.0.contains(host)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Host> {
        self.0.iter()
    }
}

impl FromIterator<Host> for Hosts {
    fn from_iter<I: IntoIterator<Item = Host>>(hosts: I) -> Self {
        Self(hosts.into_iter().collect())
    }
}

/// A host that a route refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub host: Host,
    pub why: Why,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// The route's hosts do not name it.
    Unlisted,
    /// It is named, but no tunnel to it could be opened; the judge's reason.
    Failed(String),
}

/// Judges the connections of a listener against a set of hosts.
pub trait Gate: Send + Sync {
    /// # Errors
    /// Reports failure to set the route up.
    fn serve(&self, listener: TcpListener, hosts: Hosts) -> io::Result<Box<dyn Route>>;
}

/// A served listener. Dropping it closes it: no more accepts, every tunnel
/// shut, and it waits for nothing.
pub trait Route: Send {
    fn refusals(&self) -> Vec<Refused>;
}

/// What this machine's sessions may open a CONNECT tunnel to.
#[derive(Debug)]
pub struct NetPolicy {
    pub hosts: Hosts,
    /// Allow provider-side web search, whose destinations are outside `hosts`.
    pub search: bool,
}

impl NetPolicy {
    /// Admits no host and no provider-side search.
    #[must_use]
    pub fn offline() -> Self {
        Self {
            hosts: Hosts::default(),
            search: false,
        }
    }

    #[must_use]
    pub fn admits(&self, host: &Host) -> bool {
        self.hosts.contains(host)
    }

    /// A policy admitting exactly `hosts`, with provider search enabled.
    ///
    /// # Panics
    /// Panics if a fixture host is invalid.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn for_test(hosts: &[&str]) -> Self {
        Self {
            hosts: hosts
                .iter()
                .map(|host| Host::parse(host).expect("valid fixture host"))
                .collect(),
            search: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exact_host_admits_itself_in_any_case_and_nothing_else() {
        let policy = NetPolicy::for_test(&["example.com"]);
        assert!(policy.admits(&Host::parse("Example.COM").unwrap()));
        assert!(!policy.admits(&Host::parse("evil.example.com").unwrap()));
    }

    #[test]
    fn what_is_no_plain_dns_name_is_refused_by_its_fault() {
        for (host, fault) in [
            ("*.example.com", "wildcard"),
            ("192.0.2.1", "IP literal"),
            ("[::1]", "IP literal"),
            ("example.com.", "trailing dot"),
            ("_dmarc.example.com", "underscore"),
            ("example..com", "empty label"),
            ("café.com", "ASCII"),
        ] {
            let error = Host::parse(host).unwrap_err();
            assert!(error.contains(fault), "{host}: {error}");
        }
    }
}
