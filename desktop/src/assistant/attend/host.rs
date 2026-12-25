//! The host's side: owns the machine, the folders and the `Host`, and reads no log.
//! Hears each `Chore` of the page's side; says one `Done` for the start and for each chore,
//! and at the end `Voided` and `Over`, however it ends.

use super::super::conversation::{Conversation, Shares};
use super::super::runtime::Runtime;
use super::words::{Begun, Chore, Done, Heard};
use crate::folder::manifest::Stop;
use crate::wire::Opening;
use std::panic;
use std::sync::mpsc::{Receiver, Sender};

const PANICKED: &str = "The assistant's host stopped unexpectedly.";

/// Says `Over` when dropped.
struct LastWord<'a> {
    page: &'a Sender<Heard>,
    ended: Result<(), String>,
}

impl Drop for LastWord<'_> {
    fn drop(&mut self) {
        let ended = std::mem::replace(&mut self.ended, Ok(()));
        let _ = self.page.send(Heard::Done(Done::Over(ended)));
    }
}

pub(super) fn serve(
    begin: impl FnOnce() -> Result<(Conversation, Opening), String>,
    stop: &Stop,
    page: &Sender<Heard>,
    chores: &Receiver<Chore>,
) {
    let mut last = LastWord {
        page,
        ended: Err(PANICKED.into()),
    };
    let (mut conversation, opening) = match begin() {
        Ok(begun) => begun,
        Err(why) => {
            // A stopped start was ended or replaced, which needs no telling.
            last.ended = if stop.is_stopped() { Ok(()) } else { Err(why) };
            return;
        }
    };
    // Asserted: after a panic the conversation is voided and ended, never resumed.
    let served = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        attend(&mut conversation, opening, page, chores)
    }))
    .unwrap_or_else(|_| Err(PANICKED.into()));
    conversation.shares.invalidate();
    // Before the machine stops, which may take a while.
    let voided = Done::Voided(conversation.shares.folders());
    let _ = page.send(Heard::Done(voided));
    let ended = conversation.end();
    last.ended = served.and(ended);
}

/// Holds the run open to a window while there are chores to come.
fn attend(
    Conversation { runtime, shares }: &mut Conversation,
    opening: Opening,
    page: &Sender<Heard>,
    chores: &Receiver<Chore>,
) -> Result<(), String> {
    shares.tell(runtime)?;
    let news = page.clone();
    let notify = move || drop(news.send(Heard::News));
    exarch::window::over(runtime.host(), notify, |window| {
        let say = |done| drop(page.send(Heard::Done(done)));
        say(Done::Begun(Box::new(Begun {
            window,
            root: runtime.root(),
            run_dir: runtime.host().run_dir().clone(),
            opening,
            folders: shares.folders(),
        })));
        for chore in chores {
            say(perform(runtime, shares, chore));
        }
    })
    .map_err(|why| format!("The assistant could not be reached: {why}"))
}

fn perform(runtime: &Runtime, shares: &mut Shares, chore: Chore) -> Done {
    match chore {
        Chore::Walk => {
            shares.walk();
            Done::Walked(shares.folders())
        }
        Chore::Release if shares.release(runtime) => Done::Released,
        Chore::Release => {
            Done::Failed("The assistant ended before it could begin the next job.".into())
        }
        Chore::Change(request, change) => match shares.change(runtime, request, &change) {
            Ok(None) => Done::NotYet,
            Ok(Some(outcome)) => Done::Changed(request, outcome, shares.folders()),
            Err(why) => Done::Failed(why),
        },
    }
}
