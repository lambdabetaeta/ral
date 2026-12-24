use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{self, scripted, set_provider, test_agent};
use crate::provider::scripted::{Reply, Script};
use crate::record::{Control, Forensic, Record};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn ended_agents_refuse_every_port_operation_even_while_their_names_remain() {
    let fleet = Fleet::for_test();
    let agent = test_agent(&fleet, "ended", None).unwrap();
    let port = Port::new(fleet.log.clone());
    let id = agent.id();
    port.submit(id, "queued before end".into(), None).unwrap();
    port.end(id).unwrap();
    assert!(!fleet.log.all_names_free());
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
    assert_eq!(port.waiting_for_input(id), None);
}

#[test]
fn submit_and_command_preserve_post_commit_sync_failures_through_address_and_port() {
    for command in [false, true] {
        let agent = crate::agent::Agent::for_test("system").unwrap();
        let recorder = agent.seam();
        let port = Port::new(agent.fleet.log.clone());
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
fn an_agent_waits_for_input_until_it_takes_some() {
    let fleet = Fleet::for_test();
    let mut agent = test_agent(&fleet, "agent", None).unwrap();
    let port = Port::new(fleet.log.clone());
    assert_eq!(port.waiting_for_input(agent.id()), Some(true));
    port.submit(agent.id(), "work".into(), None).unwrap();
    let (_, exchange) = testkit::take_job(&mut agent.mailbox).expect("the prompt");
    assert_eq!(port.waiting_for_input(agent.id()), Some(false));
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
    assert_eq!(port.waiting_for_input(id), None);
    let final_usage = port.usage();
    assert_eq!(
        serde_json::to_value(final_usage).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
}

#[test]
fn a_failed_run_answers_as_failed_after_its_owners_are_gone() {
    let fleet = Fleet::for_test();
    let agent = test_agent(&fleet, "gone", None).unwrap();
    let (id, seam) = (agent.id(), agent.seam());
    let port = Port::new(fleet.log.clone());
    drop(agent);
    assert!(matches!(
        port.submit(id, "late".into(), None),
        Err(Refused::Ended)
    ));
    drop(seam.fail(std::io::Error::other("injected")));
    let failed = |refused| matches!(refused, Err(Refused::Failed(_)));
    assert!(failed(port.submit(id, "late".into(), None)));
    assert!(failed(port.command(id, Command::Rewrite(Rewrite::Clear))));
    let unavailable = |why| matches!(why, WithdrawalFailed::Unavailable(_));
    assert!(unavailable(port.recall(id).unwrap_err()));
    assert!(unavailable(port.stop(id, 1.into()).unwrap_err()));
}
