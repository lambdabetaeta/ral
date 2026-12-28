use super::{SessionGuard, Tree, cmd, execution, projection, with_scoped_state};
use crate::authority::sandbox::{ExecProjection, FsProjection, SandboxProjection};
use crate::test_helper::confinement::{Output, denied, skip_beyond_baseline};

#[test]
fn only_online_projections_attach_network_capability_sids() {
    with_scoped_state(|| {
        let _session = SessionGuard;
        let tree = Tree::new();
        let mut grant = projection(&[&tree.real("A")], &[]);
        for (online, expected) in [(false, 0), (true, 2), (false, 0), (true, 2)] {
            grant.offline = !online;
            let caps = super::super::confine(
                &grant,
                None,
                &crate::process::SessionScope::default().child(),
            )
            .unwrap();
            assert_eq!(
                caps.network_capability_count(),
                expected,
                "online={online}: the token must carry exactly its network SIDs"
            );
        }
    });
}

/// The system's resolver would carry data out in the names it is asked for.
#[test]
fn an_offline_command_resolves_no_name() {
    with_scoped_state(|| {
        let _session = SessionGuard;
        let proof = crate::require_confinement!();
        let line = "powershell -NoProfile -NonInteractive -Command 'ran'; \
                    'resolved ' + [Net.Dns]::GetHostAddresses('example.com')";
        let grant = SandboxProjection {
            fs: FsProjection::Unrestricted,
            offline: true,
            gpu_withheld: false,
            exec: ExecProjection::default(),
        };
        // First, so that the control's answer is not in the resolver's cache.
        let out = execution::run(&grant, cmd().parent().unwrap(), line);
        let control: Output = std::process::Command::new(cmd())
            .args(["/d", "/s", "/c", line])
            .output()
            .unwrap()
            .into();
        if !control.stdout.contains("resolved ") {
            return skip_beyond_baseline(format!("no name resolves outside either: {control:?}"));
        }
        assert!(out.stdout.contains("ran"), "{out:?}");
        denied(&proof, &control, &out, "resolved ");
    });
}
