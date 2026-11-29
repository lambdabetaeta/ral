//! Workers join their predecessors before opening; publication requires generation ownership.

use ral_core::path::shown;
use std::panic;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::state::{Accounts, Handle, Held, Inlet, Owner, Review, Running};
use crate::assistant::conversation::{Conversation, Progress};
use crate::assistant::gate::{self, Seat, Stage};
use crate::folder::manifest::Stop;
use crate::wire::{
    AgentStateDto, Choice, ChosenFolder, ConversationEvent, ConversationUpdate, FolderAccount,
    FolderChange, FolderOutcome, JobId, ModelMenu, Opening, PickedFolder, Preparation, RequestId,
    SynodEvent, TenureDto,
};
use exarch::port::Port;
use exarch::provider::Holdings;
use exarch::record::AgentId;
use ral_core::sync::LockExt;
use tauri::{AppHandle, Emitter as _, Manager, State};
use vm_manager::FolderName;

/// Publishes only while this generation owns the conversation slot.
#[derive(Clone)]
pub(crate) struct Emitter {
    app: AppHandle,
    slot: Arc<Mutex<Owner>>,
    generation: u64,
}

impl Emitter {
    fn opening(&self, opening: Opening) {
        self.emit(ConversationUpdate::Opening { opening });
    }

    pub(crate) fn event(&self, event: SynodEvent) {
        self.emit(ConversationUpdate::Event { event });
    }

    #[allow(
        clippy::significant_drop_tightening,
        reason = "generation lookup and publication must be atomic"
    )]
    fn emit(&self, update: ConversationUpdate) {
        let held = self.slot.lock_ignore_poison();
        if let Some(handle) = held.owned_by(self.generation) {
            publish(&self.app, handle, update);
        }
    }

    /// Replaces the review with `tenures`' accounts; the caller holds the slot for this generation.
    fn tenures(&self, handle: &Handle, tenures: Vec<TenureDto>) {
        *self.app.state::<Review>().0.lock_ignore_poison() = (tenures.iter())
            .filter_map(|tenure| match &tenure.account {
                Some(FolderAccount::Kept { report }) => Some((
                    tenure.id,
                    Held {
                        folder: tenure.path.clone(),
                        report: report.clone(),
                    },
                )),
                Some(FolderAccount::Unavailable { .. }) | None => None,
            })
            .collect();
        publish(&self.app, handle, ConversationUpdate::Folders { tenures });
    }

    #[allow(
        clippy::significant_drop_tightening,
        reason = "queue snapshots and publication must stay ordered"
    )]
    fn queue(&self) {
        let held = self.slot.lock_ignore_poison();
        if let Some(handle) = held.owned_by(self.generation) {
            publish(
                &self.app,
                handle,
                ConversationUpdate::Queue {
                    messages: handle.inlet.queued(),
                },
            );
        }
    }

    #[allow(
        clippy::significant_drop_tightening,
        reason = "installation and queue publication must be atomic"
    )]
    fn install(&self, port: Port, agent: AgentId, preface: Option<String>) -> Result<bool, String> {
        let mut held = self.slot.lock_ignore_poison();
        let Some(handle) = held.owned_by_mut(self.generation) else {
            return Ok(false);
        };
        handle.inlet.install(port, agent, preface)?;
        publish(
            &self.app,
            handle,
            ConversationUpdate::Queue {
                messages: handle.inlet.queued(),
            },
        );
        Ok(true)
    }

    fn preparing(&self, stage: Preparation) {
        self.event(SynodEvent::Preparing { stage });
    }

    /// Clears registration and publishes its end in one critical section.
    #[allow(
        clippy::significant_drop_tightening,
        reason = "the slot must stay held across the emit, not just the take, so a successor can never claim it between clearing and announcing"
    )]
    fn ended(&self, explained: bool) {
        let mut held = self.slot.lock_ignore_poison();
        if let Some(handle) = held.owned_by(self.generation) {
            publish(&self.app, handle, ConversationUpdate::Ended { explained });
            *held = Owner::default();
        }
    }
}

#[allow(
    clippy::significant_drop_tightening,
    reason = "generation lookup, report invalidation and publication must be atomic"
)]
fn publish_failure(
    slot: &Mutex<Owner>,
    review: &Review,
    generation: u64,
    publish: impl FnOnce(&Handle),
) {
    let held = slot.lock_ignore_poison();
    if let Some(handle) = held.owned_by(generation) {
        review.0.lock_ignore_poison().clear();
        publish(handle);
    }
}

// Handle borrows the owner lock throughout publication.
fn publish(app: &AppHandle, handle: &Handle, update: ConversationUpdate) {
    let _ = app.emit(
        crate::seam::ipc::CONVERSATION_EVENT,
        ConversationEvent {
            attempt: handle.attempt.clone(),
            update,
        },
    );
}

/// Async keeps the blocking native dialog off the window event loop; empty when cancelled.
#[tauri::command]
pub(crate) async fn choose_folders(app: AppHandle) -> Vec<PickedFolder> {
    use tauri_plugin_dialog::DialogExt;
    (app.dialog().file())
        .set_title("Choose the folders to share for this job")
        .blocking_pick_folders()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|picked| picked.into_path().ok())
        .map(|path| PickedFolder {
            label: shown(&path),
            path,
        })
        .collect()
}

#[tauri::command]
pub(crate) fn list_models(
    app: AppHandle,
    accounts: State<'_, Accounts>,
) -> Result<ModelMenu, String> {
    let holdings = accounts.resolved()?;
    let Holdings { store, catalog, .. } = holdings;
    let instant = crate::assistant::menu::menu(store, catalog);
    super::accounts::refresh_menu_async(&app, holdings.clone());
    Ok(instant)
}

/// Attempt correlates updates; it grants no authority.
#[tauri::command]
pub(crate) fn start_conversation(
    app: AppHandle,
    state: State<'_, Running>,
    accounts: State<'_, Accounts>,
    folders: Vec<ChosenFolder>,
    choice: Choice,
    attempt: String,
) -> Result<(), String> {
    let holdings = accounts.resolved()?.clone();
    spawn_conversation(app, state.0.clone(), holdings, folders, choice, attempt)
}

/// Queued behind everything sent before it; its outcome carries `request`.
#[tauri::command]
pub(crate) fn change_folder(
    state: State<'_, Running>,
    attempt: String,
    request: RequestId,
    change: FolderChange,
) -> Result<(), String> {
    registered(&mut state.0.lock_ignore_poison(), &attempt)?
        .inlet
        .change(request, change)
}

#[tauri::command]
#[allow(
    clippy::significant_drop_tightening,
    reason = "queue mutation and publication must be atomic"
)]
pub(crate) fn send_message(
    app: AppHandle,
    state: State<'_, Running>,
    attempt: String,
    message: String,
) -> Result<(), String> {
    let mut held = state.0.lock_ignore_poison();
    let handle = registered(&mut held, &attempt)?;
    let outcome = handle.inlet.steer(message);
    publish(
        &app,
        handle,
        ConversationUpdate::Queue {
            messages: handle.inlet.queued(),
        },
    );
    outcome
}

#[tauri::command]
#[allow(
    clippy::significant_drop_tightening,
    reason = "stop and queue publication require generation ownership"
)]
pub(crate) fn stop_job(
    app: AppHandle,
    state: State<'_, Running>,
    attempt: String,
    job: JobId,
) -> Result<Vec<String>, String> {
    let mut held = state.0.lock_ignore_poison();
    let Some(handle) = (held.open().and_then(Option::as_mut)).filter(|h| h.attempt == attempt)
    else {
        return Ok(Vec::new());
    };
    let recalled = handle.inlet.stop(job)?;
    publish(
        &app,
        handle,
        ConversationUpdate::Queue {
            messages: handle.inlet.queued(),
        },
    );
    Ok(recalled)
}

#[tauri::command]
#[allow(
    clippy::significant_drop_tightening,
    reason = "queue mutation and publication must be atomic"
)]
pub(crate) fn recall_queued(
    app: AppHandle,
    state: State<'_, Running>,
    attempt: String,
) -> Result<Vec<String>, String> {
    let mut held = state.0.lock_ignore_poison();
    let handle = registered(&mut held, &attempt)?;
    let recalled = handle.inlet.recall()?;
    publish(
        &app,
        handle,
        ConversationUpdate::Queue {
            messages: handle.inlet.queued(),
        },
    );
    Ok(recalled)
}

fn registered<'a>(held: &'a mut Owner, attempt: &str) -> Result<&'a mut Handle, String> {
    let handle = held
        .open()
        .and_then(Option::as_mut)
        .ok_or_else(|| "There is no conversation running, so nothing was sent.".to_string())?;
    if handle.attempt != attempt {
        return Err(
            "This was meant for a conversation that a newer one has replaced, \
             so nothing was sent."
                .to_string(),
        );
    }
    Ok(handle)
}

/// Register atomically; the new worker joins its predecessor outside the owner lock.
fn spawn_conversation(
    app: AppHandle,
    slot: Arc<Mutex<Owner>>,
    holdings: Holdings,
    folders: Vec<ChosenFolder>,
    choice: Choice,
    attempt: String,
) -> Result<(), String> {
    static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);

    let mut held = slot.lock_ignore_poison();
    let registration = held
        .open()
        .ok_or_else(|| "The window is closing; a new conversation cannot start.".to_string())?;
    let superseded = registration.take();
    app.state::<Review>().0.lock_ignore_poison().clear();

    let baseline_stop = Stop::default();
    let emitter = Emitter {
        app,
        slot: slot.clone(),
        generation,
    };
    let thread_baseline_stop = baseline_stop.clone();
    let join = std::thread::spawn(move || {
        run_conversation(
            emitter,
            superseded,
            holdings,
            &folders,
            choice,
            thread_baseline_stop,
        );
    });
    *registration = Some(Handle {
        generation,
        attempt,
        inlet: Inlet::default(),
        join,
        baseline_stop,
    });
    drop(held);
    Ok(())
}

/// Join before the new baseline, then stand down if superseded.
fn run_conversation(
    emitter: Emitter,
    superseded: Option<Handle>,
    holdings: Holdings,
    folders: &[ChosenFolder],
    choice: Choice,
    baseline_stop: Stop,
) {
    if let Some(old) = superseded {
        emitter.preparing(Preparation::FinishingPrevious);
        let _ = old.stop().join();
    }
    if !emitter.current() {
        return;
    }
    emitter.preparing(Preparation::Starting);

    let ended = drive(&emitter, &holdings, folders, choice, &baseline_stop);

    // Ok means restart or close already vacated the slot; nothing remains to announce.
    if let Err(explained) = ended {
        emitter.ended(explained);
    }
}

/// Runs `attend`, keeping what it begins in a slot outside the unwind; `None` if it panicked.
fn caught<T>(
    attend: impl FnOnce(&mut Option<T>) -> Result<(), bool> + panic::UnwindSafe,
) -> (Option<T>, Option<Result<(), bool>>) {
    let mut begun = None;
    // Only the slot is asserted: after a panic, what it holds is voided and shut down, never
    // resumed.
    let slot = panic::AssertUnwindSafe(&mut begun);
    let attended = panic::catch_unwind(move || {
        // Moves the whole wrapper in, not its unasserted field.
        let slot = slot;
        attend(slot.0)
    });
    (begun, attended.ok())
}

/// Shuts down whatever conversation began; a panic voids its accounts first and is narrated last.
fn drive(
    emitter: &Emitter,
    holdings: &Holdings,
    folders: &[ChosenFolder],
    choice: Choice,
    stop: &Stop,
) -> Result<(), bool> {
    const STOPPED: &str = "the conversation driver stopped unexpectedly";
    // After a panic the emitter only publishes: its slot is read through `lock_ignore_poison`,
    // and each publication is one critical section.
    let publisher = panic::AssertUnwindSafe(emitter);
    let (begun, attended) = caught(|begun| {
        let publisher = &publisher;
        attend(publisher.0, holdings, folders, choice, stop, begun)
    });
    let Some(ended) = attended else {
        if let Some(mut conversation) = begun {
            gate::void(&mut conversation, emitter, STOPPED);
            let _ = finish_conversation(emitter, conversation, Err(true));
        }
        emitter.failure("The assistant's conversation driver stopped unexpectedly.".into());
        return Err(true);
    };
    match begun {
        Some(conversation) => finish_conversation(emitter, conversation, ended),
        None => ended,
    }
}

/// Begins the conversation into `begun`, admits its folders and runs it to its end.
fn attend(
    emitter: &Emitter,
    holdings: &Holdings,
    folders: &[ChosenFolder],
    choice: Choice,
    stop: &Stop,
    begun: &mut Option<Conversation>,
) -> Result<(), bool> {
    let mut sink = crate::seam::narration::Narrator::new(|event| {
        let human = matches!(&event, SynodEvent::Human { .. });
        emitter.event(event);
        if human {
            emitter.queue();
        }
    });

    let walk_emitter = emitter.clone();
    let progress: Progress = Arc::new(move |name: &FolderName, files: u64| {
        if files == 1 || files.is_multiple_of(500) {
            walk_emitter.preparing(Preparation::ReadingFolder {
                name: name.as_str().to_owned(),
                files,
            });
        }
    });
    let (conversation, opening) =
        match Conversation::begin(folders, holdings, choice, stop, &progress) {
            Ok(started) => started,
            Err(e) => {
                emitter.failure(e);
                return Err(true);
            }
        };
    let conversation = begun.insert(conversation);

    emitter.opening(opening);
    if let Err(outcome) = conversation.admit() {
        if !emitter.current() {
            return Ok(());
        }
        // No account has been shown yet, so voiding need not republish them.
        conversation.invalidate(gate::ENDED);
        emitter.emit(ConversationUpdate::FolderChanged {
            request: None,
            outcome,
        });
        return Err(true);
    }
    emitter.folders(conversation.folders());
    let preface = gate::opening(conversation);
    match emitter.install(conversation.port(), Seat::root(conversation), preface) {
        Ok(true) => {}
        Ok(false) => return Ok(()),
        Err(error) => {
            emitter.failure(error);
            gate::void(conversation, emitter, gate::ENDED);
            return Err(true);
        }
    }
    emitter.event(SynodEvent::State {
        state: AgentStateDto::Ready,
    });

    gate::run(conversation, emitter, &mut sink)
}

impl Stage for Emitter {
    fn current(&self) -> bool {
        self.slot
            .lock_ignore_poison()
            .owned_by(self.generation)
            .is_some()
    }

    fn failure(&self, message: String) {
        publish_failure(
            &self.slot,
            &self.app.state::<Review>(),
            self.generation,
            |handle| {
                publish(
                    &self.app,
                    handle,
                    ConversationUpdate::Event {
                        event: SynodEvent::Failure { message },
                    },
                );
            },
        );
    }

    #[allow(
        clippy::significant_drop_tightening,
        reason = "generation lookup, review replacement and publication must be atomic"
    )]
    fn folders(&self, tenures: Vec<TenureDto>) {
        let held = self.slot.lock_ignore_poison();
        if let Some(handle) = held.owned_by(self.generation) {
            self.tenures(handle, tenures);
        }
    }

    #[allow(
        clippy::significant_drop_tightening,
        reason = "generation lookup and publication must be atomic"
    )]
    fn job_began(&self, job: JobId) -> bool {
        let held = self.slot.lock_ignore_poison();
        let Some(handle) = held.owned_by(self.generation) else {
            return false;
        };
        publish(&self.app, handle, ConversationUpdate::JobBegan { job });
        true
    }

    #[allow(
        clippy::significant_drop_tightening,
        reason = "generation lookup, review replacement and publication must be atomic"
    )]
    fn job_done(&self, job: JobId, stopped: bool, folders: Vec<TenureDto>) {
        let held = self.slot.lock_ignore_poison();
        if let Some(handle) = held.owned_by(self.generation) {
            self.tenures(handle, folders);
            publish(
                &self.app,
                handle,
                ConversationUpdate::JobDone { job, stopped },
            );
            publish(
                &self.app,
                handle,
                ConversationUpdate::Queue {
                    messages: handle.inlet.queued(),
                },
            );
        }
    }

    fn change(&self) -> Option<(RequestId, FolderChange)> {
        let held = self.slot.lock_ignore_poison();
        held.owned_by(self.generation)?.inlet.pending()
    }

    #[allow(
        clippy::significant_drop_tightening,
        reason = "publication and the release of the messages behind the change must be atomic"
    )]
    fn changed(
        &self,
        request: RequestId,
        outcome: FolderOutcome,
        folders: Vec<TenureDto>,
        preface: Option<String>,
    ) -> Result<(), String> {
        let mut held = self.slot.lock_ignore_poison();
        let Some(handle) = held.owned_by_mut(self.generation) else {
            return Ok(());
        };
        let ends = outcome.ends();
        self.tenures(handle, folders);
        publish(
            &self.app,
            handle,
            ConversationUpdate::FolderChanged {
                request: Some(request),
                outcome,
            },
        );
        // An ending leaves the messages behind it unsent, and shown as queued.
        let forwarded = if ends {
            Ok(())
        } else {
            handle.inlet.advance(request, preface)
        };
        publish(
            &self.app,
            handle,
            ConversationUpdate::Queue {
                messages: handle.inlet.queued(),
            },
        );
        forwarded
    }

    fn heard(&self) {
        let mut held = self.slot.lock_ignore_poison();
        if let Some(handle) = held.owned_by_mut(self.generation) {
            handle.inlet.heard();
        }
    }
}

fn finish_conversation(
    emitter: &Emitter,
    conversation: Conversation,
    result: Result<(), bool>,
) -> Result<(), bool> {
    match conversation.end() {
        Ok(()) => result,
        Err(message) => {
            emitter.failure(message);
            Err(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_withdraws_current_review_but_never_a_successors_review() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let slot = Mutex::new(Owner::Open(Some(Handle {
            generation: 2,
            attempt: "next".into(),
            inlet: Inlet::default(),
            join: std::thread::spawn(|| {}),
            baseline_stop: Stop::default(),
        })));
        let held = Held {
            folder: std::path::PathBuf::from("folder"),
            report: crate::wire::WindowReport {
                files: vec![],
                unreadable: vec![],
            },
        };
        let review = Review(Mutex::new([(0.into(), held)].into()));
        let published = AtomicBool::new(false);
        publish_failure(&slot, &review, 1, |_| {
            published.store(true, Ordering::SeqCst);
        });
        assert!(!published.load(Ordering::SeqCst));
        assert!(!review.0.lock_ignore_poison().is_empty());
        publish_failure(&slot, &review, 2, |_| {
            assert!(review.0.lock_ignore_poison().is_empty());
            published.store(true, Ordering::SeqCst);
        });
        assert!(published.load(Ordering::SeqCst));
    }

    #[test]
    fn a_panic_leaves_what_was_begun_outside_the_unwind() {
        let (begun, attended) = caught(|begun: &mut Option<u8>| {
            *begun = Some(7);
            panic!("walk panicked")
        });
        assert_eq!((begun, attended), (Some(7), None));
        let (begun, attended) = caught(|_: &mut Option<u8>| Err(false));
        assert_eq!((begun, attended), (None, Some(Err(false))));
    }
}
