//! The group-owner decision and the terminal input each placement permits.

use super::keys::KeyWatcher;
use crate::process::cancel::ScopeNode;
use crate::process::{Membership, Placement, TerminalPermit};

/// Who owns the group a launch is about to land in.
pub(crate) enum TargetGroup<'a> {
    /// Its owner already chose what the stage's stdin reads.
    Stage(Membership),
    Session {
        permit: Option<TerminalPermit<'a>>,
        interactive: bool,
        home: &'a ScopeNode,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum TerminalInput {
    Readable,
    Withheld,
}

impl Placement {
    pub(crate) fn command(owner: TargetGroup<'_>) -> Self {
        match owner {
            TargetGroup::Stage(membership) => Self::Join(membership),
            TargetGroup::Session {
                permit: Some(permit),
                ..
            } => Self::Foreground(permit.loan_source().capture()),
            TargetGroup::Session {
                permit: None,
                interactive: true,
                home,
            } => Self::Inherit(KeyWatcher::sharing(home.clone())),
            TargetGroup::Session {
                permit: None,
                interactive: false,
                ..
            } => Self::NewSession,
        }
    }

    pub(crate) fn input(&self) -> TerminalInput {
        match self {
            Self::Inherit(_) | Self::Join(_) | Self::Foreground(_) => TerminalInput::Readable,
            Self::NewSession => TerminalInput::Withheld,
        }
    }
}
