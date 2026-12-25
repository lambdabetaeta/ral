use super::super::block::Chrome;
use super::*;
use crate::record::Event;

/// A live root's tab and a child's.
fn family() -> (AgentId, Tabs, AgentId) {
    let (root, child) = (AgentId::new(0), AgentId::new(1));
    let mut tabs = Tabs::new(root, "main".into(), None, None);
    tabs.born(child, "child".into(), Some(root), None);
    (root, tabs, child)
}

/// Killing one agent is never paid for out of a sibling's scrollback:
/// only the expired view goes.
#[test]
fn tick_retires_only_the_expired_view_leaving_a_live_sibling_untouched() {
    let (root, mut tabs, child) = family();
    for (id, text) in [(child, "child says hi"), (root, "root says hi")] {
        tabs.scrollback_mut(id)
            .expect("both tabs have a scrollback")
            .push_chrome(Chrome::Event(Event::note(text)));
    }
    tabs.freeze(child);
    let tab = tabs.tab_mut(child).expect("the child has a tab");
    let Life::Lingering(_, at) = &mut tab.life else {
        panic!("a dead child lingers");
    };
    *at = Instant::now()
        .checked_sub(LINGER + Duration::from_secs(1))
        .expect("an instant a minute back");

    assert!(tabs.tick(), "the expiry is a repaint cue");
    assert!(tabs.scrollback(child).is_none());
    assert_eq!(tabs.scrollback(root).unwrap().probe_figures().0, 1);
}
