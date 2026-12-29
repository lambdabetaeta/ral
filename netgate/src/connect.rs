//! Pure CONNECT decoding: no I/O, DNS or policy lookup.
//! Only `host:443` is admitted, with one agreeing `Host` header, which
//! HTTP/1.0 may omit.

use std::borrow::Cow;

use guest_abi::egress::Host;

use crate::refusal::Refusal;

pub const HEAD_MAX: usize = 8 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connect {
    pub host: Host,
}

/// # Errors
/// Incomplete heads return `Ok(None)`; invalid CONNECT heads return a final [`Refusal`].
pub fn decode(buf: &[u8]) -> Result<Option<Connect>, Refusal> {
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut req = httparse::Request::new(&mut headers);
    let head_len = match req.parse(buf) {
        Ok(httparse::Status::Complete(n)) => n,
        Ok(httparse::Status::Partial) => {
            return if buf.len() > HEAD_MAX {
                Err(Refusal {
                    status: 431,
                    reason: Cow::Borrowed("CONNECT head exceeds 8 KiB"),
                })
            } else {
                Ok(None)
            };
        }
        Err(_) => {
            return Err(Refusal {
                status: 400,
                reason: Cow::Borrowed("malformed request head"),
            });
        }
    };
    if head_len > HEAD_MAX {
        return Err(Refusal {
            status: 431,
            reason: Cow::Borrowed("CONNECT head exceeds 8 KiB"),
        });
    }
    if buf.len() > head_len {
        return Err(Refusal {
            status: 400,
            reason: Cow::Borrowed("surplus bytes after CONNECT head"),
        });
    }
    if req.method != Some("CONNECT") {
        return Err(Refusal {
            status: 405,
            reason: Cow::Borrowed("only CONNECT is accepted"),
        });
    }

    // Reject raw userinfo before `Authority` parsing, which accepts it.
    let target = req.path.ok_or(Refusal {
        status: 400,
        reason: Cow::Borrowed("missing request target"),
    })?;
    if target.as_bytes().contains(&b'@') {
        return Err(Refusal {
            status: 403,
            reason: Cow::Borrowed("userinfo not accepted in CONNECT target"),
        });
    }
    let authority: http::uri::Authority = target.parse().map_err(|_| Refusal {
        status: 400,
        reason: Cow::Borrowed("malformed CONNECT target"),
    })?;

    let host = authority.host();
    let is_ip_literal = match host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        Some(v6) => v6.parse::<std::net::Ipv6Addr>().is_ok(),
        None => host.parse::<std::net::IpAddr>().is_ok(),
    };
    if is_ip_literal {
        return Err(Refusal {
            status: 403,
            reason: Cow::Borrowed("IP literal target refused"),
        });
    }
    match authority.port_u16() {
        Some(443) => {}
        Some(_) => {
            return Err(Refusal {
                status: 403,
                reason: Cow::Borrowed("only port 443 is accepted"),
            });
        }
        None => {
            return Err(Refusal {
                status: 403,
                reason: Cow::Borrowed("target is missing a port"),
            });
        }
    }
    let target_host = host.to_ascii_lowercase();

    let mut host_header = None;
    for h in req.headers.iter() {
        if h.name.is_empty() {
            break;
        }
        if h.name.eq_ignore_ascii_case("host") {
            if host_header.is_some() {
                return Err(Refusal {
                    status: 400,
                    reason: Cow::Borrowed("repeated Host header"),
                });
            }
            host_header = Some(
                std::str::from_utf8(h.value)
                    .map_err(|_| Refusal {
                        status: 400,
                        reason: Cow::Borrowed("Host header is not UTF-8"),
                    })?
                    .trim()
                    .to_ascii_lowercase(),
            );
        }
    }
    match host_header {
        Some(named) if named != target_host && named != format!("{target_host}:443") => {
            return Err(Refusal {
                status: 400,
                reason: Cow::Borrowed("Host header disagrees with target"),
            });
        }
        // `httparse` admits no version but 1.0 and 1.1.
        None if req.version == Some(1) => {
            return Err(Refusal {
                status: 400,
                reason: Cow::Borrowed("missing Host header"),
            });
        }
        _ => {}
    }

    let host = Host::parse(&target_host).map_err(|_| Refusal {
        status: 403,
        reason: Cow::Borrowed("host rejected by policy shape"),
    })?;
    Ok(Some(Connect { host }))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests {
    use super::*;

    fn head(lines: &[&str]) -> Vec<u8> {
        format!("{}\r\n\r\n", lines.join("\r\n")).into_bytes()
    }

    fn connect(target: &str, host_header: &str) -> Vec<u8> {
        head(&[
            &format!("CONNECT {target} HTTP/1.1"),
            &format!("Host: {host_header}"),
        ])
    }

    /// The heads refused with each status, and with each reason where it is a promise.
    #[test]
    fn bad_heads_are_refused() {
        let to_itself = |target: &str| connect(target, target);
        let to_example = |target: &str| connect(target, "example.com:443");
        let from_host = |host: &str| connect("example.com:443", host);
        let old = |hosts: &[&str]| head(&[&["CONNECT example.com:443 HTTP/1.0"], hosts].concat());
        let methods = [
            "GET", "POST", "HEAD", "PUT", "DELETE", "OPTIONS", "PATCH", "TRACE", "connect",
        ];
        let many = "\r\nX: v".repeat(32);
        let long = format!("example.com\r\nX-Pad: {}", "a".repeat(HEAD_MAX));
        for (status, reason, heads) in [
            (
                405,
                None,
                (methods.iter())
                    .map(|method| {
                        let line = format!("{method} example.com:443 HTTP/1.1");
                        head(&[&line, "Host: example.com"])
                    })
                    .collect(),
            ),
            (
                403,
                Some("IP literal target refused"),
                ["169.254.169.254:443", "[::1]:443"].map(to_itself).to_vec(),
            ),
            (
                403,
                Some("userinfo not accepted in CONNECT target"),
                vec![connect(
                    "archive.ubuntu.com@169.254.169.254:443",
                    "169.254.169.254:443",
                )],
            ),
            (
                403,
                None,
                [
                    "example.com",
                    "example.com:8443",
                    "under_score.example:443",
                    "example.com.:443",
                ]
                .map(to_itself)
                .to_vec(),
            ),
            (
                400,
                None,
                [
                    "https://example.com/:443",
                    "/index.html",
                    "example.com:443#frag",
                    "example.com:44\x013",
                ]
                .map(to_example)
                .to_vec(),
            ),
            (
                400,
                Some("missing Host header"),
                vec![head(&["CONNECT example.com:443 HTTP/1.1"])],
            ),
            (
                400,
                Some("repeated Host header"),
                vec![
                    from_host("example.com:443\r\nHost: example.com:443"),
                    old(&["Host: example.com", "Host: example.com"]),
                ],
            ),
            (
                400,
                Some("Host header disagrees with target"),
                vec![
                    from_host("other.example:443"),
                    old(&["Host: other.example"]),
                ],
            ),
            (
                400,
                None,
                vec![
                    from_host("example.com:8443"),
                    b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.\xff\r\n\r\n".to_vec(),
                    from_host(&format!("example.com{many}")),
                ],
            ),
            (
                400,
                Some("surplus bytes after CONNECT head"),
                vec![[&from_host("example.com:443"), &b"extra bytes"[..]].concat()],
            ),
            (431, None, vec![from_host(&long), vec![b'a'; HEAD_MAX + 1]]),
        ] {
            for head in heads {
                let said = String::from_utf8_lossy(&head);
                let refused = decode(&head).expect_err(&said);
                assert_eq!(refused.status, status, "{said}");
                assert!(
                    reason.is_none_or(|why| refused.reason == why),
                    "{refused:?}: {said}"
                );
            }
        }
    }

    #[test]
    fn good_heads_are_admitted_and_name_their_host() {
        for head in [
            connect("example.com:443", "example.com:443"),
            connect("example.com:443", "example.com"),
            connect("example.com:443", "  example.com:443  "),
            connect("ExAmPlE.CoM:443", "ExAmPlE.CoM:443"),
            head(&[
                "CONNECT example.com:443 HTTP/1.1",
                "Host: example.com:443",
                "User-Agent: curl/8.0",
                "Proxy-Connection: Keep-Alive",
            ]),
            head(&["CONNECT example.com:443 HTTP/1.0"]),
            head(&["CONNECT example.com:443 HTTP/1.0", "Host: example.com:443"]),
        ] {
            let said = String::from_utf8_lossy(&head);
            let admitted = decode(&head).expect(&said).expect(&said);
            assert_eq!(admitted.host.as_str(), "example.com", "{said}");
        }
    }

    #[test]
    fn a_partial_head_returns_ok_none() {
        let buf = b"CONNECT example.com:443 HTTP/1.1\r\nHost: example";
        assert_eq!(decode(buf), Ok(None));
    }
}
