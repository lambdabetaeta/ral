//! Shared loopback callback listener and platform browser launchers.

use crate::site::{Silent, site};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::timeout;

const CALLBACK_PATH: &str = "/auth/callback";

#[derive(Clone, Copy)]
struct Policy {
    flow: Duration,
    request: Duration,
    response: Duration,
    connections: usize,
    line_bytes: usize,
}

const POLICY: Policy = Policy {
    flow: Duration::from_mins(15),
    request: Duration::from_secs(2),
    response: Duration::from_millis(100),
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
        let callback = receive(listener, state.into(), cancel, POLICY).await?;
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
        let _ = std::thread::Builder::new().spawn(move || ral_core::process::wait(browser));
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

/// Serve connections until one brings the callback, or the flow ends.
async fn receive(
    listener: TcpListener,
    state: Arc<str>,
    cancel: &Arc<AtomicBool>,
    policy: Policy,
) -> CallbackResult {
    let listener = listener
        .set_nonblocking(true)
        .and_then(|()| tokio::net::TcpListener::from_std(listener))
        .map_err(|e| format!("could not configure callback listener: {e}"))?;
    let (stream, result) = tokio::select! {
        biased;
        waited = super::wait(policy.flow, cancel) => {
            waited?;
            return Err("browser sign-in timed out; please try again".into());
        }
        settled = settle(&listener, &state, policy) => settled?,
    };
    acknowledged(stream, result, policy.response, cancel).await
}

/// The first callback, with the connection that awaits its answer.
async fn settle(
    listener: &tokio::net::TcpListener,
    state: &Arc<str>,
    policy: Policy,
) -> Result<(TcpStream, CallbackResult), String> {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            Some(served) = connections.join_next() => {
                if let Some(settled) =
                    served.map_err(|e| format!("callback listener panicked: {e}"))?
                {
                    return Ok(settled);
                }
            }
            // At the cap the next one waits in the backlog.
            accepted = listener.accept(), if connections.len() < policy.connections => {
                let stream = match accepted {
                    Ok((stream, _)) => stream,
                    // Its peer left before it was taken.
                    Err(e) if matches!(
                        e.kind(),
                        ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset | ErrorKind::Interrupted
                    ) => continue,
                    Err(e) => return Err(format!("could not accept callback connection: {e}")),
                };
                connections.spawn(serve(stream, Arc::clone(state), policy));
            }
        }
    }
}

/// Answer a stray; hand a callback back unanswered.
async fn serve(
    mut stream: TcpStream,
    state: Arc<str>,
    policy: Policy,
) -> Option<(TcpStream, CallbackResult)> {
    let line = timeout(policy.request, request_line(&mut stream, policy.line_bytes))
        .await
        .ok()??;
    let (status, settled) = parse_request(&line, &state);
    if let Some(result) = settled {
        return Some((stream, result));
    }
    let _ = timeout(policy.response, answer(&mut stream, status)).await;
    None
}

/// The first line, if it ends within `limit` bytes.
async fn request_line(stream: &mut TcpStream, limit: usize) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    let mut reader = tokio::io::BufReader::new(stream.take(limit as u64));
    reader.read_until(b'\n', &mut line).await.ok()?;
    line.ends_with(b"\n").then_some(line)
}

/// A callback counts before its answer is written, unless it came after a cancellation.
async fn acknowledged(
    mut stream: impl AsyncWrite + Unpin,
    result: CallbackResult,
    budget: Duration,
    cancel: &Arc<AtomicBool>,
) -> CallbackResult {
    tokio::select! {
        biased;
        waited = super::wait(budget, cancel) => waited?,
        _ = answer(&mut stream, "200 OK") => {}
    }
    result
}

async fn answer(stream: &mut (impl AsyncWrite + Unpin), status: &str) -> std::io::Result<()> {
    let body = if status == "200 OK" {
        "Callback received. You can close this tab."
    } else {
        "This request was not accepted."
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await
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
