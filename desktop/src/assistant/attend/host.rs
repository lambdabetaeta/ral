//! The host's side: owns the machine and the `Host`, and reads no log. Says `Begun` and, however
//! it ends, `Over`.

use super::super::conversation::Conversation;
use super::super::stop::Stop;
use super::words::{Begun, Done, Heard};
use crate::wire::Opening;
use std::convert::Infallible;
use std::panic;
use std::sync::mpsc::{self, Receiver, Sender};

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
    stay: &Receiver<Infallible>,
) {
    let mut last = LastWord {
        page,
        ended: Err(PANICKED.into()),
    };
    let (conversation, opening) = match begin() {
        Ok(begun) => begun,
        Err(why) => {
            // A stopped start was ended or replaced, which needs no telling.
            last.ended = if stop.is_stopped() { Ok(()) } else { Err(why) };
            return;
        }
    };
    // Asserted: after a panic the conversation is voided and ended, never resumed.
    let served = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        attend(&conversation, opening, page, stay)
    }))
    .unwrap_or_else(|_| Err(PANICKED.into()));
    let ended = conversation.end();
    last.ended = served.and(ended);
}

/// Holds the run open to a window for as long as the page's side has the other end of `stay`.
fn attend(
    Conversation {
        runtime,
        project,
        product,
    }: &Conversation,
    opening: Opening,
    page: &Sender<Heard>,
    stay: &Receiver<Infallible>,
) -> Result<(), String> {
    let news = page.clone();
    let notify = move || drop(news.send(Heard::News));
    exarch::window::over(runtime.host(), project.clone(), notify, |window| {
        let begun = Begun {
            window,
            root: runtime.root(),
            run_dir: runtime.host().run_dir().clone(),
            opening,
            product,
            mode: runtime.mode(),
        };
        let _ = page.send(Heard::Done(Done::Begun(Box::new(begun))));
        let Err(mpsc::RecvError) = stay.recv();
    })
    .map_err(|why| format!("The assistant could not be reached: {why}"))
}
