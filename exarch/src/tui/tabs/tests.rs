use super::super::block::Chrome;
use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{TestAgent, TestAgentSpec, test_agent};
use crate::bus::UsageMeter;
use std::sync::Arc;

/// A root that stays resolvable while its fixture lives.
fn root() -> (Arc<Fleet>, TestAgent) {
    let fleet = Fleet::for_test();
    let root = test_agent(&fleet, TestAgentSpec::new("main")).expect("a fresh root");
    (fleet, root)
}

/// A subagent tab whose agent has already settled — the ordinary state of a
/// tab the frontend still draws.
fn born(tabs: &mut Tabs, id: AgentId, name: &str, parent: Option<AgentId>) {
    tabs.born(id, &Born::for_test(name, parent), None);
}

/// Killing one agent is never paid for out of a sibling's scrollback:
/// only the expired view goes.
#[test]
fn tick_retires_only_the_expired_view_leaving_a_live_sibling_untouched() {
    let (fleet, root) = root();
    let mut tabs = Tabs::new(
        root.id(),
        &Born::for_test("main", None),
        Port::new(fleet.registry.clone(), UsageMeter::default()),
        None,
    );
    let child = AgentId::new(root.id().get() + 1);
    born(&mut tabs, child, "child", Some(root.id()));
    for (id, text) in [(child, "child says hi"), (root.id(), "root says hi")] {
        tabs.scrollback_mut(id)
            .expect("both tabs have a scrollback")
            .push_chrome(Chrome::Note(text.into()));
    }
    tabs.died(child);
    // Backdate rather than wait LINGER out in a test.
    let tab = tabs.tab_mut(child).expect("the child has a tab");
    let Life::Lingering(_, at) = &mut tab.life else {
        panic!("a dead child lingers");
    };
    *at = Instant::now()
        .checked_sub(LINGER + Duration::from_secs(1))
        .expect("an instant a minute back");

    assert!(tabs.tick(), "the expiry is a repaint cue");

    assert!(
        tabs.scrollback(child).is_none(),
        "the dead child is gone once past LINGER, its scrollback with it"
    );
    assert_eq!(
        tabs.scrollback(root.id()).unwrap().probe_figures().0,
        1,
        "the live root's own block survives the sibling's expiry untouched"
    );
}

#[test]
fn job_opened_and_settled_update_only_the_named_tab() {
    use crate::record::{Commit, Control, NonEmpty, Record};

    let (fleet, root) = root();
    let mut tabs = Tabs::new(
        root.id(),
        &Born::for_test("main", None),
        Port::new(fleet.registry.clone(), UsageMeter::default()),
        None,
    );
    let child = AgentId::new(root.id().get() + 1);
    born(&mut tabs, child, "child", Some(root.id()));
    let land = |tabs: &mut Tabs, id, prev, number, control| {
        tabs.scrollback_mut(id)
            .unwrap()
            .commit(&Commit::placeholder(
                id,
                prev,
                number,
                NonEmpty::one(Record::Control(control)),
            ));
    };
    assert_eq!(tabs.focused_job(), None);
    land(&mut tabs, root.id(), 0, 7, Control::JobOpened);
    assert_eq!(tabs.focused_job(), Some(JobId::from(7)));
    land(&mut tabs, child, 0, 11, Control::JobOpened);
    assert_eq!(tabs.focused_job(), Some(JobId::from(7)));
    tabs.set_focus(child);
    assert_eq!(tabs.focused_job(), Some(JobId::from(11)));
    land(
        &mut tabs,
        root.id(),
        7,
        12,
        Control::JobSettled {
            job: JobId::from(7),
            stopped: true,
        },
    );
    assert_eq!(tabs.focused_job(), Some(JobId::from(11)));
    land(
        &mut tabs,
        child,
        11,
        13,
        Control::JobSettled {
            job: JobId::from(11),
            stopped: false,
        },
    );
    assert_eq!(tabs.focused_job(), None);
    tabs.set_focus(root.id());
    assert_eq!(tabs.focused_job(), None);
}
