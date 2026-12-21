//! Debug witness for strict cell order and the poison-preserving wait site.

use crate::record::AgentId;

#[derive(Clone, Copy)]
pub(super) enum Silent {
    CellWait,
}
impl crate::site::Site for Silent {}

#[cfg(debug_assertions)]
std::thread_local! {
    static HELD: std::cell::RefCell<Vec<AgentId>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) struct Entered {
    #[cfg(debug_assertions)]
    id: AgentId,
}

impl Entered {
    pub(super) fn new(id: AgentId) -> Self {
        #[cfg(debug_assertions)]
        {
            HELD.with_borrow_mut(|held| {
                assert!(
                    held.last().is_none_or(|last| *last < id),
                    "agent {id}'s cell must follow the held cells in strict ID order: {held:?}"
                );
                held.push(id);
            });
            Self { id }
        }
        #[cfg(not(debug_assertions))]
        {
            let _ = id;
            Self {}
        }
    }
}

impl Drop for Entered {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        HELD.with_borrow_mut(|held| {
            let released = held.pop();
            debug_assert_eq!(released, Some(self.id));
        });
    }
}
