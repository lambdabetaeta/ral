use super::super::block::Chrome;
use super::*;
use crate::agent::fleet::Fleet;
use crate::agent::testkit::{TestAgent, TestAgentSpec, test_agent};
use crate::bus::UsageMeter;

/// A live root's tab and that of a child whose agent has already settled.
fn family() -> (TestAgent, Tabs, AgentId) {
    let fleet = Fleet::for_test();
    let root = test_agent(&fleet, TestAgentSpec::new("main")).unwrap();
    let port = Port::new(fleet.registry.clone(), UsageMeter::default());
    let mut tabs = Tabs::new(root.id(), &Born::for_test("main", None), port, None);
    let child = AgentId::new(root.id().get() + 1);
    tabs.born(child, &Born::for_test("child", Some(root.id())), None);
    (root, tabs, child)
}

/// Killing one agent is never paid for out of a sibling's scrollback:
/// only the expired view goes.
#[test]
fn tick_retires_only_the_expired_view_leaving_a_live_sibling_untouched() {
    let (root, mut tabs, child) = family();
    for (id, text) in [(child, "child says hi"), (root.id(), "root says hi")] {
        tabs.scrollback_mut(id)
            .expect("both tabs have a scrollback")
            .push_chrome(Chrome::Note(text.into()));
    }
    tabs.died(child);
    let tab = tabs.tab_mut(child).expect("the child has a tab");
    let Life::Lingering(_, at) = &mut tab.life else {
        panic!("a dead child lingers");
    };
    *at = Instant::now()
        .checked_sub(LINGER + Duration::from_secs(1))
        .expect("an instant a minute back");

    assert!(tabs.tick(), "the expiry is a repaint cue");
    assert!(tabs.scrollback(child).is_none());
    assert_eq!(tabs.scrollback(root.id()).unwrap().probe_figures().0, 1);
}

#[test]
fn job_opened_and_settled_update_only_the_named_tab() {
    use crate::record::{Commit, Control, NonEmpty, Record};

    let (root, mut tabs, child) = family();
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
    let settled = |job, stopped| Control::JobSettled {
        job: JobId::from(job),
        stopped,
    };
    assert_eq!(tabs.focused_job(), None);
    land(&mut tabs, root.id(), 0, 7, Control::JobOpened);
    land(&mut tabs, child, 0, 11, Control::JobOpened);
    assert_eq!(tabs.focused_job(), Some(JobId::from(7)));
    land(&mut tabs, root.id(), 7, 12, settled(7, true));
    assert_eq!(tabs.focused_job(), None);
    tabs.set_focus(child);
    assert_eq!(tabs.focused_job(), Some(JobId::from(11)));
    land(&mut tabs, child, 11, 13, settled(11, false));
    assert_eq!(tabs.focused_job(), None);
}
