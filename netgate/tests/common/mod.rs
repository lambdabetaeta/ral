//! What a guest and a command's listener are both refused.

use std::net::SocketAddr;

/// What a test resolver answers for every admitted name.
pub const PUBLIC: &str = "93.184.216.34:443";

pub fn connect_request(host: &str) -> Vec<u8> {
    format!("CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\nUser-Agent: test\r\n\r\n")
        .into_bytes()
}

/// A request that a gate admitting `a.example` alone refuses.
pub struct Refusal {
    pub status: u16,
    /// A part of the status line's reason.
    pub reason: String,
    /// The host the ledger names, if the request got far enough to name one.
    pub host: &'static str,
    pub request: Vec<u8>,
    /// The client closes its side after the request.
    pub half_close: bool,
    /// What the resolver answers.
    pub resolve_to: Option<SocketAddr>,
    /// Resolutions and dials.
    pub calls: (usize, usize),
}

/// `unlisted` is the gate's refusal of `off-list.example`.
pub fn refusals(unlisted: &str) -> Vec<Refusal> {
    let prefix = b"CONNECT a.example:443 HTTP/1.1\r\nX-Pad: ";
    let overlong = [
        prefix.as_slice(),
        &vec![b'a'; netgate::connect::HEAD_MAX - prefix.len()],
    ]
    .concat();
    let refusal = |status, reason: &str, host, request, calls| Refusal {
        status,
        reason: reason.to_owned(),
        host,
        request,
        half_close: false,
        resolve_to: Some(PUBLIC.parse().unwrap()),
        calls,
    };
    let confused = connect_request("archive.ubuntu.com@169.254.169.254");
    vec![
        Refusal {
            half_close: true,
            ..refusal(400, "", "", b"CONNECT a.ex".to_vec(), (0, 0))
        },
        refusal(431, "", "", overlong, (0, 0)),
        refusal(403, "", "", confused, (0, 0)),
        refusal(
            403,
            unlisted,
            "off-list.example",
            connect_request("off-list.example"),
            (0, 0),
        ),
        Refusal {
            resolve_to: Some("169.254.169.254:443".parse().unwrap()),
            ..refusal(
                403,
                "no public address",
                "a.example",
                connect_request("a.example"),
                (1, 0),
            )
        },
        Refusal {
            resolve_to: None,
            ..refusal(502, "", "a.example", connect_request("a.example"), (1, 0))
        },
        refusal(502, "", "a.example", connect_request("a.example"), (1, 1)),
    ]
}
