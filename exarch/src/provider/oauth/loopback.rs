//! Shared loopback callback listener and platform browser launchers.

use crate::site::{Silent, site};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const CALLBACK_PATH: &str = "/auth/callback";

#[derive(Clone, Copy)]
struct Policy {
    flow: Duration,
    request: Duration,
    response: Duration,
    poll: Duration,
    connections: usize,
    line_bytes: usize,
}

const POLICY: Policy = Policy {
    flow: Duration::from_mins(15),
    request: Duration::from_secs(2),
    response: Duration::from_millis(100),
    poll: Duration::from_millis(50),
    connections: 8,
    line_bytes: 16 * 1024,
};

/// A browser sign-in that waits for its callback.
pub(super) struct BrowserSignIn {
    listener: TcpListener,
    state: String,
    redirect: String,
    verifier: String,
}

/// The code that the callback brought, and what it is exchanged with.
pub(super) struct Authorization {
    pub code: String,
    pub client_id: Option<String>,
    pub redirect: String,
    pub verifier: String,
}

impl BrowserSignIn {
    /// Listen on the first free one of `ports` and open the browser on the URL,
    /// also returned, that `authorize` makes of the redirect to it under `host`,
    /// the PKCE challenge and the state.
    pub fn open(
        host: &str,
        ports: [u16; 2],
        authorize: impl FnOnce(&str, &str, &str) -> Result<String, String>,
    ) -> Result<(Self, String), String> {
        let (verifier, challenge) = super::pkce();
        let state = super::random_b64url(32);
        let addrs = ports.map(|port| SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        let listener = site!(Silent::CallbackListener, TcpListener::bind(&addrs[..]))
            .map_err(|e| format!("could not bind a callback listener: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("could not read listener address: {e}"))?
            .port();
        let redirect = format!("http://{host}:{port}{CALLBACK_PATH}");
        let url = authorize(&redirect, &challenge, &state)?;
        launch_browser(&url);
        let sign_in = Self {
            listener,
            state,
            redirect,
            verifier,
        };
        Ok((sign_in, url))
    }

    /// Wait until the browser brings the code back.
    pub async fn wait_for_code(self, cancel: &Arc<AtomicBool>) -> Result<Authorization, String> {
        let Self {
            listener,
            state,
            redirect,
            verifier,
        } = self;
        let cancel = Arc::clone(cancel);
        let callback =
            tokio::task::spawn_blocking(move || receive(&listener, &state, &cancel, POLICY))
                .await
                .map_err(|e| format!("callback listener panicked: {e}"))??;
        Ok(Authorization {
            code: callback.code,
            client_id: callback.client_id,
            redirect,
            verifier,
        })
    }
}

/// Ask for a browser. Even one that starts may be on a screen the user cannot
/// see, so a failure is not reported and the URL is shown either way.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn launch_browser(url: &str) {
    const OPENER: &str = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    open_with(OPENER, url);
}

/// Start `opener` on `url`, kept off the terminal, which the sign-in overlay is using.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn open_with(opener: &str, url: &str) {
    use std::process::{Command, Stdio};

    let mut cmd = site!(Silent::BrowserLaunch, Command::new(opener));
    cmd.arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(browser) = ral_core::process::spawn(&mut cmd) {
        // To reap it.
        let _ = std::thread::spawn(move || ral_core::process::wait(browser));
    }
}

#[cfg(target_os = "windows")]
fn launch_browser(url: &str) {
    use std::ptr;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let file = windows_shell_target(url);
    // Not `cmd /C start`: cmd reads the query's '&' as a separator and truncates the URL.
    let _ = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            WINDOWS_OPEN.as_ptr(),
            file.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
}

#[cfg(target_os = "windows")]
const WINDOWS_OPEN: [u16; 5] = [b'o' as u16, b'p' as u16, b'e' as u16, b'n' as u16, 0];

#[cfg(target_os = "windows")]
fn windows_shell_target(url: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    std::ffi::OsStr::new(url).encode_wide().chain([0]).collect()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn launch_browser(_url: &str) {}

struct Callback {
    code: String,
    client_id: Option<String>,
}

fn receive(
    listener: &TcpListener,
    expected_state: &str,
    cancel: &AtomicBool,
    policy: Policy,
) -> Result<Callback, String> {
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("could not configure callback listener: {e}"))?;
    receive_from(
        || {
            let (stream, _) = listener.accept()?;
            Ok(stream.set_nonblocking(true).is_ok().then_some(stream))
        },
        expected_state,
        cancel,
        policy,
    )
}

/// [`receive`] over any source of connections: `accept` yields a waiting
/// connection, `None` for one unfit to serve, or `WouldBlock` when none waits.
fn receive_from<S: Read + Write>(
    mut accept: impl FnMut() -> std::io::Result<Option<S>>,
    expected_state: &str,
    cancel: &AtomicBool,
    policy: Policy,
) -> Result<Callback, String> {
    let deadline = Instant::now() + policy.flow;
    let mut pending = Vec::new();
    let mut settled = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("sign-in cancelled".into());
        }
        if Instant::now() >= deadline {
            return settled
                .unwrap_or_else(|| Err("browser sign-in timed out; please try again".into()));
        }
        if settled.is_none() {
            for _ in 0..policy.connections {
                match accept() {
                    Ok(Some(stream)) => {
                        if pending.len() < policy.connections {
                            pending.push(Connection {
                                stream,
                                deadline: (Instant::now() + policy.request).min(deadline),
                                phase: Phase::Reading(Vec::new()),
                            });
                        }
                    }
                    Ok(None) => {}
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(e) => return Err(format!("could not accept callback connection: {e}")),
                }
            }
        }
        for mut connection in std::mem::take(&mut pending) {
            let now = Instant::now();
            match connection.advance(now, policy.line_bytes) {
                Progress::Closed => continue,
                Progress::Pending => {}
                Progress::Line(line) => {
                    let (status, result) = parse_request(&line, expected_state);
                    connection.respond(status, (now + policy.response).min(deadline));
                    // Written now: after a late wake its deadline would have passed.
                    let written = connection.advance(now, policy.line_bytes);
                    let unsent = matches!(written, Progress::Pending).then_some(connection);
                    if result.is_some() {
                        // Once settled, only the acknowledgement may delay returning.
                        settled = result;
                        pending = Vec::from_iter(unsent);
                        break;
                    }
                    pending.extend(unsent);
                    continue;
                }
            }
            pending.push(connection);
        }
        if pending.is_empty()
            && let Some(result) = settled.take()
        {
            return result;
        }
        let next = pending.iter().map(|c| c.deadline).min().unwrap_or(deadline);
        std::thread::sleep(
            policy
                .poll
                .min(next.min(deadline).saturating_duration_since(Instant::now())),
        );
    }
}

struct Connection<S> {
    stream: S,
    deadline: Instant,
    phase: Phase,
}

enum Phase {
    Reading(Vec<u8>),
    Writing { response: Vec<u8>, sent: usize },
}

enum Progress {
    Pending,
    Closed,
    Line(Vec<u8>),
}

impl<S: Read + Write> Connection<S> {
    fn advance(&mut self, now: Instant, limit: usize) -> Progress {
        if now >= self.deadline {
            return Progress::Closed;
        }
        let error = match &mut self.phase {
            Phase::Reading(line) => {
                let mut bytes = [0; 1024];
                let available = bytes.len().min(limit - line.len());
                match self.stream.read(&mut bytes[..available]) {
                    Ok(0) => return Progress::Closed,
                    Ok(n) => {
                        line.extend_from_slice(&bytes[..n]);
                        if let Some(end) = line.iter().position(|&b| b == b'\n') {
                            line.truncate(end + 1);
                            return Progress::Line(std::mem::take(line));
                        }
                        if line.len() == limit {
                            return Progress::Closed;
                        }
                        return Progress::Pending;
                    }
                    Err(e) => e,
                }
            }
            Phase::Writing { response, sent } => match self.stream.write(&response[*sent..]) {
                Ok(0) => return Progress::Closed,
                Ok(n) => {
                    *sent += n;
                    return if *sent == response.len() {
                        Progress::Closed
                    } else {
                        Progress::Pending
                    };
                }
                Err(e) => e,
            },
        };
        if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) {
            Progress::Pending
        } else {
            Progress::Closed
        }
    }

    fn respond(&mut self, status: &'static str, deadline: Instant) {
        let body = if status == "200 OK" {
            "Callback received. You can close this tab."
        } else {
            "This request was not accepted."
        };
        self.phase = Phase::Writing {
            response: format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ).into_bytes(),
            sent: 0,
        };
        self.deadline = deadline;
    }
}

type CallbackResult = Result<Callback, String>;

fn parse_request(line: &[u8], expected_state: &str) -> (&'static str, Option<CallbackResult>) {
    let bad = ("400 Bad Request", None);
    let Ok(line) = std::str::from_utf8(line) else {
        return bad;
    };
    let Some(line) = line.strip_suffix("\r\n") else {
        return bad;
    };
    let parts: Vec<_> = line.split(' ').collect();
    let [method, target, version] = parts.as_slice() else {
        return bad;
    };
    if !matches!(*version, "HTTP/1.0" | "HTTP/1.1")
        || !target.starts_with('/')
        || target.starts_with("//")
        || target
            .bytes()
            .any(|b| b.is_ascii_control() || matches!(b, b'\\' | b'#'))
    {
        return bad;
    }
    if *method != "GET" || target.split('?').next() != Some(CALLBACK_PATH) {
        return ("404 Not Found", None);
    }
    let Ok(url) = reqwest::Url::parse(&format!("http://localhost{target}")) else {
        return bad;
    };
    let mut fields = std::collections::BTreeMap::new();
    for (key, value) in url.query_pairs() {
        if matches!(
            key.as_ref(),
            "state" | "code" | "error" | "client_id" | "error_description"
        ) && fields
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            return bad;
        }
    }
    if fields.get("state").map(String::as_str) != Some(expected_state) {
        return bad;
    }
    let result = match (fields.remove("code"), fields.remove("error")) {
        (Some(code), None) if !code.is_empty() => Ok(Callback {
            code,
            client_id: fields.remove("client_id"),
        }),
        (None, Some(error)) if !error.is_empty() => {
            let detail = fields.remove("error_description").unwrap_or_default();
            let safe: String = format!("{error}: {detail}")
                .chars()
                .filter(|c| !c.is_control())
                .take(256)
                .collect();
            Err(format!("sign-in failed: {safe}"))
        }
        _ => Err("callback must carry an authorization code or an issuer error, not both".into()),
    };
    ("200 OK", Some(result))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test code")]
mod tests;
