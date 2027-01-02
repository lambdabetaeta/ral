use super::super::block::Chrome;
use super::super::matrix;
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
    tabs.freeze(child, |_| false);
    let tab = tabs.tab_mut(child).expect("the child has a tab");
    let Life::Lingering(_, at) = &mut tab.life else {
        panic!("a dead child lingers");
    };
    *at = Instant::now()
        .checked_sub(LINGER + Duration::from_secs(1))
        .expect("an instant a minute back");

    tabs.tick(|_| false);
    assert!(tabs.scrollback(child).is_none());
    assert_eq!(tabs.scrollback(root).unwrap().probe_figures().blocks, 1);

    let list = |height| {
        let rows = tabs.rows(|_| false, |_| None);
        let lines = matrix::strip(&rows, root, None, height, 1);
        lines.iter().map(ToString::to_string).collect::<Vec<_>>()
    };
    let roomy = list(8);
    assert_eq!(roomy.len(), 2);
    assert_eq!(roomy[1], " 1 ended");
    assert_eq!(list(1), roomy[..1]);
}
