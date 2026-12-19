//! Workers join their predecessors before opening; publication requires generation ownership.

use ral_core::path::shown;
use std::panic;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::state::{Accounts, Handle, Held, Inlet, Owner, Review, Running};
use crate::assistant::conversation::{Conversation, Progress};
use crate::assistant::gate::{self, Order, Seat, Stage};
use crate::folder::manifest::Stop;
use crate::product::{Product, RuntimeMode, StartOptions};
use crate::wire::{
    AgentStateDto, Choice, ChosenFolder, ConversationEvent, ConversationUpdate, DesktopEvent,
    FolderAccount, FolderChange, FolderOutcome, JobId, ModelMenu, Opening, PickedFolder,
    Preparation, ProductBootstrap, ProductCapabilities, Profile, RequestId, SignInServiceInfo,
    TenureDto,
};
use exarch::port::Port;
use exarch::provider::{self, Holdings, Selected, oauth};
use exarch::record::{AgentId, PostId};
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

    fn event(&self, event: DesktopEvent) {
        self.events(vec![event]);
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

    fn events(&self, events: Vec<DesktopEvent>) {
        publish_events(&self.slot, self.generation, events, |handle, update| {
            publish(&self.app, handle, update);
        });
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
        if !handle.inlet.install(port, agent, preface)? {
            return Ok(false);
        }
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
        self.event(DesktopEvent::Preparing { stage });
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
    reason = "batch publication and its queue refresh must stay ordered"
)]
fn publish_events(
    slot: &Mutex<Owner>,
    generation: u64,
    events: Vec<DesktopEvent>,
    mut publish: impl FnMut(&Handle, ConversationUpdate),
) {
    let human = events
        .iter()
        .any(|event| matches!(event, DesktopEvent::Human { .. }));
    let held = slot.lock_ignore_poison();
    if let Some(handle) = held.owned_by(generation) {
        publish(handle, ConversationUpdate::Events { events });
        if human {
            publish(
                handle,
                ConversationUpdate::Queue {
                    messages: handle.inlet.queued(),
                },
            );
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

/// Async: probing for the guest image must not stall the window.
#[tauri::command(async)]
pub(crate) fn bootstrap(product: State<'_, &'static Product>) -> ProductBootstrap {
    let vm_unavailable = exarch::vm::available(product.app, product.rootfs).err();
    ProductBootstrap {
        product: product.app.name().to_string(),
        name: product.name.to_string(),
        tagline: product.tagline.to_string(),
        default_runtime: if vm_unavailable.is_none() {
            product.runtimes.default_runtime()
        } else {
            RuntimeMode::Host
        },
        profiles: product
            .profiles
            .iter()
            .copied()
            .map(Profile::from)
            .collect(),
        logins: product
            .logins
            .iter()
            .map(|login| SignInServiceInfo {
                id: (*login).into(),
                label: login.title().to_string(),
                methods: oauth::methods(*login)
                    .iter()
                    .copied()
                    .map(Into::into)
                    .collect(),
            })
            .collect(),
        vm_unavailable,
        capabilities: ProductCapabilities {
            live_pages: product.live_pages,
            diff_review: product.diff_review,
            mid_session_model_switch: product.mid_session_model_switch,
            runtime_choice: product.runtimes.offered(),
        },
    }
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
    accounts: State<'_, Accounts>,
    product: State<'_, &'static Product>,
    folders: Vec<ChosenFolder>,
    choice: Choice,
    options: StartOptions,
    attempt: String,
) -> Result<(), String> {
    let holdings = accounts.resolved()?.clone();
    let product = *product;
    spawn_conversation(
        app,
        attempt,
        Box::new(move |stop, progress| {
            Conversation::begin(
                product, options, &folders, &holdings, choice, stop, progress,
            )
        }),
    )
}

#[tauri::command]
pub(crate) fn switch_model(
    state: State<'_, Running>,
    accounts: State<'_, Accounts>,
    product: State<'_, &'static Product>,
    attempt: String,
    choice: Choice,
) -> Result<(), String> {
    if !product.mid_session_model_switch {
        return Err(format!(
            "{} does not support switching models mid-session.",
            product.name
        ));
    }
    let holdings = accounts.resolved()?;
    let selected = crate::assistant::accounts::select_account(&holdings.store, choice, *product)?;
    let tuning = provider::Tuning::for_model(selected.effort.as_deref(), &selected.model)?;
    let pick = provider::Pick {
        choice: provider::Choice {
            account: selected.account,
            model: selected.model,
            via: None,
        },
        tuning,
    };
    registered(&mut state.0.lock_ignore_poison(), &attempt)?
        .inlet
        .switch_model(pick)
}

/// The worker winds down, still publishing to `attempt` until it releases the slot; a start
/// meanwhile supersedes it, and a close joins it. One already replaced or gone has nothing to end.
#[tauri::command]
pub(crate) fn end_conversation(state: State<'_, Running>, attempt: String) {
    let mut held = state.0.lock_ignore_poison();
    if let Some(handle) = (held.open().and_then(Option::as_mut)).filter(|h| h.attempt == attempt) {
        handle.end();
    }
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

/// Queued behind everything sent before it; a `rewound` event says when it is made, an error
/// in the transcript when the assistant refuses it.
#[tauri::command]
pub(crate) fn rewind(state: State<'_, Running>, attempt: String, turn: u64) -> Result<(), String> {
    registered(&mut state.0.lock_ignore_poison(), &attempt)?
        .inlet
        .rewind(turn)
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

/// Begins a conversation from what the window chose.
type Begin = Box<
    dyn FnOnce(&Stop, &Progress) -> Result<(Conversation, Opening), String>
        + Send
        + panic::UnwindSafe,
>;

/// Register atomically; the new worker joins its predecessor outside the owner lock.
fn spawn_conversation(app: AppHandle, attempt: String, begin: Begin) -> Result<(), String> {
    static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);

    let slot = app.state::<Running>().0.clone();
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
        run_conversation(&emitter, superseded, &thread_baseline_stop, begin);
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

/// Join before the new baseline, stand down if superseded or ended meanwhile, and release the
/// slot however the run ends.
fn run_conversation(emitter: &Emitter, superseded: Option<Handle>, stop: &Stop, begin: Begin) {
    if let Some(old) = superseded {
        emitter.preparing(Preparation::FinishingPrevious);
        let _ = old.stop().join();
    }
    // Ok: a restart, a close or the window's end stood it down, which needs no explaining.
    let explained = if emitter.current() {
        emitter.preparing(Preparation::Starting);
        drive(emitter, stop, begin).err().unwrap_or(true)
    } else {
        true
    };
    emitter.ended(explained);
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
fn drive(emitter: &Emitter, stop: &Stop, begin: Begin) -> Result<(), bool> {
    const STOPPED: &str = "the conversation driver stopped unexpectedly";
    // After a panic the emitter only publishes: its slot is read through `lock_ignore_poison`,
    // and each publication is one critical section.
    let publisher = panic::AssertUnwindSafe(emitter);
    let (begun, attended) = caught(|begun| {
        let publisher = &publisher;
        attend(publisher.0, stop, begin, begun)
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

/// Begins the conversation into `begun` and runs it to its end.
fn attend(
    emitter: &Emitter,
    stop: &Stop,
    begin: Begin,
    begun: &mut Option<Conversation>,
) -> Result<(), bool> {
    let walk_emitter = emitter.clone();
    let progress: Progress = Arc::new(move |name: &FolderName, files: u64| {
        if files == 1 || files.is_multiple_of(500) {
            walk_emitter.preparing(Preparation::ReadingFolder {
                name: name.as_str().to_owned(),
                files,
            });
        }
    });
    // A stopped attempt was ended or replaced: whatever stood it down needs no narrating.
    let (conversation, opening) = match begin(stop, &progress) {
        Ok(started) => started,
        Err(_) if stop.is_stopped() => return Ok(()),
        Err(e) => {
            emitter.failure(e);
            return Err(true);
        }
    };
    let mut sink = crate::seam::narration::Narrator::new(|events| emitter.events(events));
    let conversation = begun.insert(conversation);
    if stop.is_stopped() {
        return Ok(());
    }

    emitter.opening(opening);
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
    emitter.event(DesktopEvent::State {
        state: AgentStateDto::Ready,
    });

    gate::run(conversation, emitter, &mut sink)
}

impl Stage for Emitter {
    fn current(&self) -> bool {
        self.slot
            .lock_ignore_poison()
            .owned_by(self.generation)
            .is_some_and(Handle::live)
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
                    ConversationUpdate::Events {
                        events: vec![DesktopEvent::Failure { message }],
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

    fn order(&self) -> Option<Order> {
        let held = self.slot.lock_ignore_poison();
        held.owned_by(self.generation)?.inlet.pending()
    }

    fn rewind(&self) -> Result<Option<PostId>, String> {
        let held = self.slot.lock_ignore_poison();
        held.owned_by(self.generation)
            .map_or(Ok(None), |handle| handle.inlet.post_rewind())
    }

    fn rewound(&self, preface: Option<String>) {
        let mut held = self.slot.lock_ignore_poison();
        if let Some(handle) = held.owned_by_mut(self.generation) {
            handle.inlet.rewound(preface);
        }
    }

    fn unrewound(&self) {
        let mut held = self.slot.lock_ignore_poison();
        if let Some(handle) = held.owned_by_mut(self.generation) {
            handle.inlet.unrewound();
        }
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

    fn model_changed(&self, selected: Selected) {
        // Every pick this window makes, at `begin` and in `switch_model`, is `Tuning::for_model`'s.
        let effort = provider::effort_label(&selected.tuning.effort)
            .expect("Tuning::for_model yields only efforts the ladder names")
            .to_string();
        self.emit(ConversationUpdate::ModelChanged {
            opening: Opening {
                account: selected.account,
                label: selected.label,
                model: selected.model,
                effort,
            },
        });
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
    fn only_a_current_human_batch_refreshes_the_queue_once_after_publication() {
        let mut inlet = Inlet::default();
        inlet.steer("pending".into()).unwrap();
        let slot = Mutex::new(Owner::Open(Some(Handle {
            generation: 2,
            attempt: "current".into(),
            inlet,
            join: std::thread::spawn(|| {}),
            baseline_stop: Stop::default(),
        })));
        let human = |text: &str| DesktopEvent::Human {
            text: text.into(),
            turn: None,
        };
        let helper = DesktopEvent::HelperDone {
            name: "worker".into(),
            ok: true,
            elapsed_secs: 1.0,
        };
        let batch = vec![human("before"), helper.clone(), human("after")];
        let mut updates = Vec::new();
        let mut collect = |_: &Handle, update| updates.push(update);
        publish_events(&slot, 1, batch.clone(), &mut collect);
        publish_events(&slot, 2, vec![helper], &mut collect);
        publish_events(&slot, 2, batch, collect);

        assert_eq!(
            serde_json::to_value(updates).unwrap(),
            serde_json::json!([
                {"type": "events", "events": [
                    {"type": "helper_done", "name": "worker", "ok": true, "elapsed_secs": 1.0},
                ]},
                {"type": "events", "events": [
                    {"type": "human", "text": "before", "turn": null},
                    {"type": "helper_done", "name": "worker", "ok": true, "elapsed_secs": 1.0},
                    {"type": "human", "text": "after", "turn": null},
                ]},
                {"type": "queue", "messages": ["pending"]},
            ])
        );
    }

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
