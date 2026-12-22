//! Engines receive a closed command/environment and a protocol stream on fd 3.

use std::fs::File;
use std::io;
use std::net::Ipv4Addr;
use std::os::fd::{AsRawFd, OwnedFd};
use std::process::Command;
use std::time::{Duration, Instant};

use rustix::process::Pid;

use crate::reap;
use crate::vsock;
use guest_abi::boot::Boot;
use guest_abi::layout::{ENGINE_FD, ENGINE_FLAG, HOME, SCRATCH, WORK};
use guest_abi::link::PROXY_PORT;

/// Engines live here, beside `ral-exec`, so maintenance can freeze them and nothing else.
pub(crate) const ENGINE_CGROUP: &str = "/sys/fs/cgroup/ral-engine";

/// The entire unnetworked environment; nothing is inherited from PID 1.
const BASE: &[(&str, &str)] = &[
    ("HOME", HOME),
    (
        "PATH",
        "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
    ),
    ("TMPDIR", SCRATCH),
    ("LANG", "C.UTF-8"),
    // TERM=dumb: the engine speaks a protocol and has no terminal capabilities.
    ("TERM", "dumb"),
];

const NO_PROXY: &str = "localhost,127.0.0.1,::1";

/// `HTTP_PROXY` stays unset: absolute-form HTTP requests would require a second parser.
pub(crate) fn environment(gateway: Option<Ipv4Addr>) -> Vec<(&'static str, String)> {
    let mut env: Vec<(&'static str, String)> = BASE
        .iter()
        .map(|(name, value)| (*name, (*value).to_string()))
        .collect();
    if let Some(gateway) = gateway {
        let proxy = format!("http://{gateway}:{PROXY_PORT}");
        for name in ["HTTPS_PROXY", "https_proxy"] {
            env.push((name, proxy.clone()));
        }
        for name in ["NO_PROXY", "no_proxy"] {
            env.push((name, NO_PROXY.to_string()));
        }
    }
    env
}

/// The host listens before boot; retries cover the listener race.
const PATIENCE: Duration = Duration::from_secs(5);

const RETRY: Duration = Duration::from_millis(100);

fn command(boot: &Boot, session: &str) -> Command {
    let mut cmd = Command::new(&boot.engine);
    cmd.args([ENGINE_FLAG, session]);
    cmd.env_clear();
    cmd.envs(environment(boot.net.as_ref().map(|net| net.link().gateway)));
    cmd.current_dir(WORK);
    cmd
}

pub(crate) fn control_plane(port: u32) -> Result<OwnedFd, String> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match vsock::dial_host(port) {
            Ok(socket) => return Ok(socket),
            Err(err) => {
                if Instant::now() >= deadline {
                    return Err(format!(
                        "could not reach the host's control plane on vsock port {port} after \
                         {}s: {err}. The host must be listening on that port before the guest \
                         boots; is `ral.port` the port the session manager published?",
                        PATIENCE.as_secs()
                    ));
                }
                std::thread::sleep(RETRY);
            }
        }
    }
}

/// Each engine leads its own session, so a signal to its group reaches its descendants and not PID 1.
/// It joins [`ENGINE_CGROUP`] before exec, so a frozen cgroup stops it there.
/// Its one argument is its session, the cgroup its commands live in.
pub(crate) fn spawn(boot: &Boot, connection: &OwnedFd, session: &str) -> Result<Pid, String> {
    let socket = connection.as_raw_fd();
    let path = format!("{ENGINE_CGROUP}/cgroup.procs");
    let cgroup = File::options().write(true).open(&path).map_err(|err| {
        format!(
            "could not open {path} to place a new engine where maintenance can freeze it: {err}"
        )
    })?;
    let procs = cgroup.as_raw_fd();
    let mut cmd = command(boot, session);
    // SAFETY: between fork and exec, only async-signal-safe syscalls; no allocation or locking.
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(move || {
            // First, as `dup2` below may replace `procs`; `0` names the writing process.
            if libc::write(procs, b"0".as_ptr().cast(), 1) < 0 {
                return Err(io::Error::last_os_error());
            }
            // Children inherit the awaited-signal block and must unmask before exec.
            reap::unblock()?;
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if socket != ENGINE_FD {
                if libc::dup2(socket, ENGINE_FD) < 0 {
                    return Err(io::Error::last_os_error());
                }
                libc::close(socket);
            }
            // Clear CLOEXEC even when the socket already equals ENGINE_FD and dup2 would do nothing.
            if libc::fcntl(ENGINE_FD, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn().map_err(|err| {
        format!(
            "could not start the engine at {}: {err}. Either the engine could not join \
             {ENGINE_CGROUP}, or `ral.engine` is not the path the boot artifact put the \
             ral/exarch binary at.",
            boot.engine
        )
    })?;
    // The descriptor must outlive the fork that writes through it.
    drop(cgroup);
    Ok(Pid::from_child(&child))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GATEWAY: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 2);

    #[test]
    fn an_environment_sets_each_variable_once_and_a_proxy_only_with_a_network() {
        for (gateway, proxy) in [(None, None), (Some(GATEWAY), Some("http://10.0.2.2:3128"))] {
            let env = environment(gateway);
            let named: std::collections::BTreeMap<_, _> =
                env.iter().map(|(name, value)| (*name, &**value)).collect();
            assert_eq!(named.len(), env.len(), "a variable is set twice");
            assert!(named.values().all(|value| !value.is_empty()));
            assert!(named["PATH"].split(':').all(|dir| dir.starts_with('/')));
            for name in ["HTTPS_PROXY", "https_proxy"] {
                assert_eq!(named.get(name).copied(), proxy);
            }
            for name in ["NO_PROXY", "no_proxy"] {
                assert_eq!(named.contains_key(name), gateway.is_some());
            }
            for name in ["HTTP_PROXY", "http_proxy"] {
                assert!(!named.contains_key(name), "plain HTTP is never proxied");
            }
        }
    }
}
