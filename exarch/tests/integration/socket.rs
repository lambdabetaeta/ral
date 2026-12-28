//! The engine protocol's liveness rules against a real engine child
//! (`docs/ral-wiki/design/engine-protocol.md`): this binary re-exec'd with
//! `--engine`, its protocol socket one end of a `socketpair`.

#![cfg(unix)]

use exarch::test_helper;
use ral_core::carrier::{Disconnect, DispatchLoss, SocketTransport, Transport};
use ral_core::environ::EnvVars;
use ral_core::fact::{ConnectionClosed, ConnectionFailure, ExitCode as _};
use ral_core::path::EnginePath;
use ral_core::protocol::channel::Liveness;
use ral_core::protocol::{Attach, DispatchId, EngineSpec, FreshSession, Report, Run, RunResult};
use ral_core::source::SourceOrigin;
use std::time::{Duration, Instant};

/// Kills and reaps the engine on drop, so none outlives a failed assertion.
struct EngineChild(std::process::Child);

impl Drop for EngineChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// An engine attached to a session rooted in the returned directory.
fn attached(liveness: Liveness) -> (SocketTransport, EngineChild, tempfile::TempDir) {
    let (transport, child) = test_helper::engine_over_socketpair(liveness);
    let child = EngineChild(child);
    let dir = tempfile::tempdir().unwrap();
    let at = EnginePath::Host(dir.path().to_path_buf());
    let scratch = dir.path().to_string_lossy().into_owned();
    let session = FreshSession {
        env: EnvVars::from_pairs([(exarch::app::SCRATCH_VAR.to_owned(), scratch)]).unwrap(),
        ..FreshSession::new(at)
    };
    let spec = EngineSpec::new(exarch::ENGINE_DEFINITIONS[0].tag);
    transport.attach(Attach::fresh(spec, session));
    transport.await_attached(None).unwrap();
    (transport, child, dir)
}

fn dispatch(
    transport: &SocketTransport,
    id: DispatchId,
    source: &str,
) -> Result<Report, DispatchLoss> {
    let run = Run::captured(source, SourceOrigin::named("<test>"));
    transport.dispatch(id, run, &mut (), None)
}

/// Nothing but the engine's answers to the host's pings crosses the protocol
/// while the session idles past its read deadline.
#[test]
fn an_idle_session_stays_alive_on_the_heartbeat_alone() {
    let deadline = Duration::from_millis(500);
    let (transport, _child, _dir) = attached(Liveness {
        interval: Duration::from_millis(25),
        deadline,
        patience: Duration::from_secs(25),
    });
    std::thread::sleep(deadline + deadline / 2);
    assert!(transport.disconnect_cause().is_none());
}

/// A same-user process, this one, may not read the engine's.
#[cfg(target_os = "linux")]
#[test]
fn an_engine_is_not_dumpable() {
    use std::os::unix::fs::MetadataExt;
    let (_transport, child, _dir) = attached(Liveness::default());
    let owner = |pid| std::fs::metadata(format!("/proc/{pid}/mem")).unwrap().uid();
    assert_eq!(owner(child.0.id()), 0);
    // Root owns either.
    assert!(owner(std::process::id()) != 0 || rustix::process::geteuid().is_root());
}

/// The scoped dispatcher may strike before it sends: the engine keeps the
/// strike and spends it on the run it names.
#[test]
fn a_cancel_that_overtakes_its_dispatch_still_stops_the_run() {
    let (transport, _child, _dir) = attached(Liveness::default());
    let id = DispatchId(7);
    transport.control().cancel(id);
    let started = Instant::now();
    let report = dispatch(&transport, id, "/bin/sleep 30").expect("the engine answers");
    assert!(started.elapsed() < Duration::from_secs(10), "it slept");
    let Report::Ran(RunResult { ending, .. }) = report else {
        panic!("the run must reach evaluation, got {report:?}");
    };
    // Its scope is cancelled before it first looks, so `sleep` never starts.
    assert_eq!(ending.code(), 143);
}

/// The engine sees the end of its socket, cancels the run and exits.
#[test]
fn a_dead_peer_fails_the_in_flight_run_as_cancelled() {
    let (transport, mut child, dir) = attached(Liveness::default());
    let within = Duration::from_secs(20);
    std::thread::scope(|threads| {
        let source = "echo up > started; /bin/sleep 30";
        let run = threads.spawn(|| dispatch(&transport, DispatchId(1), source));
        let started = || dir.path().join("started").exists().then_some(());
        ral_core::test_helper::eventually(within, started).expect("the run starts");
        transport.disconnect(Disconnect::Lost(ConnectionFailure::Closed(
            ConnectionClosed::TransportDropped,
        )));
        assert!(run.join().unwrap().is_err());
    });
    let exited = || child.0.try_wait().unwrap();
    ral_core::test_helper::eventually(within, exited).expect("the engine exits");
}
