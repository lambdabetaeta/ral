use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{self, TestAgentSpec, scripted, set_provider, test_agent};
use crate::provider::scripted::{Reply, Script};
use crate::record::{Control, Forensic, LocalControl, NonEmpty, Record, Selected};
use std::time::Instant;

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn ended_agents_refuse_every_port_operation_even_while_their_names_remain() {
    let fleet = Fleet::for_test();
    let agent = test_agent(&fleet, TestAgentSpec::new("ended")).unwrap();
    let port = Port::new(fleet.registry.clone(), UsageMeter::default());
    let id = agent.id();
    port.submit(id, "queued before end".into(), None).unwrap();
    port.end(id).unwrap();
    assert!(!fleet.registry.is_empty());
    assert!(matches!(
        port.submit(id, "late".into(), None),
        Err(Refused::Ended)
    ));
    assert_eq!(port.queued(id), Err(Ended(id)));
    assert!(matches!(port.recall(id), Err(WithdrawalFailed::Ended(Ended(ended))) if ended == id));
    assert!(
        matches!(port.stop(id, 1.into()), Err(WithdrawalFailed::Ended(Ended(ended))) if ended == id)
    );
    assert!(matches!(
        port.command(id, Command::Read(Read::Context)),
        Err(Refused::Ended)
    ));
    assert_eq!(port.end(id), Err(EndRefused::Ended(Ended(id))));
    assert!(port.row(id).is_none());
    assert!(!port.is_live(id));
    assert!(port.roster().is_empty());
}

#[test]
fn submit_and_command_preserve_post_commit_sync_failures_through_address_and_port() {
    for command in [false, true] {
        let agent = crate::agent::Agent::for_test("system").unwrap();
        let recorder = agent.seam();
        let port = Port::new(agent.fleet.registry.clone(), UsageMeter::default());
        recorder.before_sync(|| Err(std::io::Error::other("port sync failure")));
        let result = if command {
            port.command(agent.id(), Command::Read(Read::Context))
        } else {
            port.submit(agent.id(), "queued".into(), None)
        };
        assert!(matches!(result, Err(Refused::Unsynced(_))));
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("possibly already read")
        );
    }
}

#[test]
fn roster_orders_live_mailbox_rows_by_id_with_their_recorded_selection_and_waiting_state() {
    let fleet = Fleet::for_test();
    let first = test_agent(&fleet, TestAgentSpec::new("z-first")).unwrap();
    let mut second = test_agent(&fleet, TestAgentSpec::new("a-second")).unwrap();
    let ended = test_agent(&fleet, TestAgentSpec::new("ended")).unwrap();
    fleet.registry.exit_root(ended.id(), Cause::Cancelled);
    let selected = Selected::for_test("published-model");
    second
        .mailbox
        .try_transact(|txn| {
            txn.commit(
                NonEmpty::one(LocalControl::ModelChanged {
                    selected: selected.clone(),
                }),
                vec![],
            )
        })
        .map(drop)
        .unwrap();
    let port = Port::new(fleet.registry.clone(), UsageMeter::default());
    port.submit(second.id(), "working".into(), None).unwrap();
    let (_, exchange) = testkit::take_job(&mut second.mailbox, false)
        .expect("the second agent takes its queued prompt");
    let rows = port.roster();
    assert_eq!(
        rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        [first.id(), second.id()]
    );
    assert!(rows[0].waiting_for_input);
    first
        .inspect(|view| assert_eq!(&rows[0].selected, view.selected()))
        .unwrap();
    assert!(!rows[1].waiting_for_input);
    assert_eq!(rows[1].selected, selected);
    assert!(port.row(ended.id()).is_none());
    drop(exchange);
}

#[test]
fn a_port_retained_across_host_end_keeps_final_run_usage_but_no_live_rows() {
    let mut root = testkit::trunk(false);
    set_provider(
        &mut root,
        scripted(
            "test-model",
            Script::new()
                .then(Reply::stalled("partial"))
                .then(Reply::text("recovered")),
        ),
    );
    let host = testkit::host(root);
    let id = host.children()[0];
    let port = host.port();
    port.submit(id, "go".into(), None).unwrap();
    let deadline = Instant::now() + WAIT;
    let mut expected = Usage::default();
    loop {
        let signal = host
            .feed()
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the exchange settles after recovering from a stalled turn");
        if let Signal::Commit(commits) = signal {
            let mut settled = false;
            for record in commits.iter().flat_map(crate::record::Commit::records) {
                match record.value() {
                    Record::Forensic(Forensic::UsageDelta { usage, .. }) => expected += *usage,
                    Record::Control(Control::JobSettled { .. }) => settled = true,
                    _ => {}
                }
            }
            if settled {
                break;
            }
        }
    }
    assert_eq!(
        expected.unreported, 1,
        "the run's usage is not an empty total"
    );
    assert_eq!(host.end(), [] as [String; 0]);
    assert!(port.roster().is_empty());
    assert!(port.row(id).is_none());
    let final_usage = port.usage();
    assert_eq!(
        serde_json::to_value(final_usage).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
}
