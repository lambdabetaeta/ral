//! Where an MCP server is.

use crate::failure::DecodeRefusal;
use ral_core::data::FOValue;
use ral_core::data::datum::Datum;
use ral_core::fact::{DecodeCause, DecodeFailure};
use reqwest::Url;
use std::fmt;
use std::str::FromStr;

/// `https` anywhere, or `http` to this computer. It has one spelling, so equal is equal as text.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Address(Url);

impl Address {
    pub(crate) fn url(&self) -> &Url {
        &self.0
    }

    /// Whether it is this computer's, and so in the clear and asked without a proxy.
    pub(crate) fn is_here(&self) -> bool {
        self.0.scheme() == "http"
    }
}

impl FromStr for Address {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let url = Url::parse(text).map_err(|why| {
            format!("this is no address ({why}): write it whole, like https://mcp.example.com/mcp")
        })?;
        let here = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
        if !(url.scheme() == "https" || url.scheme() == "http" && here) {
            return Err(
                "an MCP server's address begins with https://, or with http:// where it is on \
                 this computer (127.0.0.1, [::1] or localhost)"
                    .into(),
            );
        }
        // Before anything repeats the address, since a password may stand there.
        if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
            return Err(
                "an MCP server's address has no user name, no password and no #: a token is \
                 saved for it with `exarch login ADDRESS`"
                    .into(),
            );
        }
        if url.as_str() != text {
            return Err(format!("write this address as {url}"));
        }
        Ok(Self(url))
    }
}

impl Datum for Address {
    fn encode(self) -> FOValue {
        self.to_string().encode()
    }

    fn decode(v: &FOValue) -> Result<Self, DecodeFailure> {
        (String::decode(v)?.parse())
            .map_err(|why| DecodeFailure::new(DecodeCause::host(&DecodeRefusal::Address(why))))
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_has_one_spelling_and_a_safe_scheme() {
        let kept = "https://mcp.example.com/ https://mcp.example.com/mcp?tools=a \
                    http://127.0.0.1:8931/mcp http://[::1]/mcp http://localhost:8931/";
        for text in kept.split(' ') {
            assert_eq!(text.parse::<Address>().unwrap().to_string(), text);
        }
        let refused = "mcp.example.com/mcp https://mcp.example.com https://MCP.example.com/mcp \
                       https://mcp.example.com:443/mcp https://mcp.example.com/a/../mcp \
                       https://mcp.example.com/mcp# http://mcp.example.com/mcp http://127.1/mcp \
                       http://127.0.0.2/mcp http://localhost.example.com/mcp ftp://localhost/mcp \
                       http://localhost@example.com/mcp https://me:hunter2@mcp.example.com/mcp";
        for text in refused.split(' ') {
            let why = text.parse::<Address>().unwrap_err();
            assert!(!why.contains("hunter2"), "{why}");
        }
    }
}
