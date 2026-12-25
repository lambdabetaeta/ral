//! Workers join their predecessors before opening; publication requires generation ownership.

use ral_core::path::shown;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use super::state::{Accounts, Handle, Held, Owner, Review, Running};
use crate::assistant::attend::{self, Ask, End, Heard};
use crate::assistant::conversation::{Conversation, Progress};
use crate::folder::manifest::Stop;
use crate::product::{Product, RuntimeMode, StartOptions};
use crate::wire::{
    Choice, ChosenFolder, ConversationEvent, ConversationUpdate, DesktopEvent, FolderAccount,
    FolderChange, JobId, ModelMenu, Opening, PickedFolder, Preparation, ProductBootstrap,
    ProductCapabilities, Profile, RequestId, SignInServiceInfo, TenureDto, TenureId,
};
use exarch::provider::{self, oauth};
use ral_core::sync::LockExt;
use tauri::{AppHandle, Emitter as _, Manager, State};
use vm_manager::FolderName;

/// Publishes only while this generation owns the conversation slot, but for words given back.
#[derive(Clone)]
pub(crate) struct Emitter {
    app: AppHandle,
    slot: Arc<Mutex<Owner>>,
    generation: u64,
    attempt: String,
}

impl Emitter {
    #[allow(
        clippy::significant_drop_tightening,
        reason = "generation lookup, review replacement and publication must be atomic"
    )]
    fn emit(&self, update: ConversationUpdate) {
        let held = self.slot.lock_ignore_poison();
        let owned = held.owned_by(self.generation).is_some();
        if admit(owned, &self.app.state::<Review>(), &update) {
            publish(&self.app, &self.attempt, update);
        }
    }

    fn preparing(&self, stage: Preparation) {
        let events = vec![DesktopEvent::Preparing { stage }];
        self.emit(ConversationUpdate::Events { events });
    }

    /// Gives back the words still asked, clears the slot and publishes the end, in one critical
    /// section: words are asked under the same lock, so none is lost.
    #[allow(
        clippy::significant_drop_tightening,
        reason = "the slot must stay held across the emit, not just the take, so a successor can never claim it between clearing and announcing"
    )]
    fn ended(&self, end: End, heard: &mpsc::Receiver<Heard>) {
        let mut held = self.slot.lock_ignore_poison();
        let texts = attend::words_in(heard);
        if !texts.is_empty() {
            let why = end.why_unsent().map(str::to_owned);
            let back = ConversationUpdate::Back { texts, why };
            publish(&self.app, &self.attempt, back);
        }
        if held.owned_by(self.generation).is_some() {
            *held = Owner::default();
            let explained = !matches!(end, End::Unexplained);
            publish(
                &self.app,
                &self.attempt,
                ConversationUpdate::Ended { explained },
            );
        }
    }
}

/// Whether to publish `update`, keeping the review in step with it. `owned`: the slot is still
/// this conversation's.
fn admit(owned: bool, review: &Review, update: &ConversationUpdate) -> bool {
    match update {
        // Words are the user's, whoever has the slot now.
        ConversationUpdate::Back { .. } => return true,
        _ if !owned => return false,
        ConversationUpdate::Folders { tenures } => {
            *review.0.lock_ignore_poison() = reviewed(tenures);
        }
        // No account stands once the conversation has failed.
        ConversationUpdate::Events { events }
            if (events.iter()).any(|event| matches!(event, DesktopEvent::Failure { .. })) =>
        {
            review.0.lock_ignore_poison().clear();
        }
        _ => {}
    }
    true
}

/// The accounts that `tenures` stand by.
fn reviewed(tenures: &[TenureDto]) -> BTreeMap<TenureId, Held> {
    (tenures.iter())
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
        .collect()
}

fn publish(app: &AppHandle, attempt: &str, update: ConversationUpdate) {
    let _ = app.emit(
        crate::seam::ipc::CONVERSATION_EVENT,
        ConversationEvent {
            attempt: attempt.to_owned(),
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
    let instant = crate::assistant::menu::menu(&holdings.store);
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
    let tuning = provider::Tuning::at(selected.effort.as_deref())?;
    let pick = provider::Pick {
        choice: provider::Choice {
            account: selected.account,
            model: selected.model,
            via: None,
        },
        tuning,
    };
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Ask::Model(pick))
}

/// The worker winds down, still publishing to `attempt` until it releases the slot; a start
/// meanwhile supersedes it, and a close joins it. One already replaced or gone has nothing to end.
#[tauri::command]
pub(crate) fn end_conversation(state: State<'_, Running>, attempt: String) {
    if let Ok(handle) = registered(&state.0.lock_ignore_poison(), &attempt) {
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
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Ask::Change(request, change))
}

#[tauri::command]
pub(crate) fn send_message(
    state: State<'_, Running>,
    attempt: String,
    message: String,
) -> Result<(), String> {
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Ask::Say(message))
}

#[tauri::command]
pub(crate) fn stop_job(
    state: State<'_, Running>,
    attempt: String,
    job: JobId,
) -> Result<(), String> {
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Ask::Stop(job))
}

#[tauri::command]
pub(crate) fn recall_queued(state: State<'_, Running>, attempt: String) -> Result<(), String> {
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Ask::Recall)
}

/// A `rewound` event says when it is made, an error in the transcript when the assistant
/// refuses it.
#[tauri::command]
pub(crate) fn rewind(state: State<'_, Running>, attempt: String, turn: u64) -> Result<(), String> {
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Ask::Rewind(turn))
}

fn registered<'a>(held: &'a Owner, attempt: &str) -> Result<&'a Handle, String> {
    let handle = held
        .current()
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
type Begin = Box<dyn FnOnce(&Stop, &Progress) -> Result<(Conversation, Opening), String> + Send>;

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

    let stop = Stop::default();
    let emitter = Emitter {
        app,
        slot: slot.clone(),
        generation,
        attempt: attempt.clone(),
    };
    let (page, heard) = mpsc::channel();
    let (thread_stop, thread_page) = (stop.clone(), page.clone());
    let join = std::thread::spawn(move || {
        run_conversation(
            &emitter,
            superseded,
            &thread_stop,
            begin,
            &thread_page,
            &heard,
        );
    });
    *registration = Some(Handle {
        generation,
        attempt,
        page,
        join,
        stop,
    });
    drop(held);
    Ok(())
}

/// One conversation, begun once the one before it has ended; its slot is released however it
/// ends.
fn run_conversation(
    emitter: &Emitter,
    superseded: Option<Handle>,
    stop: &Stop,
    begin: Begin,
    page: &mpsc::Sender<Heard>,
    heard: &mpsc::Receiver<Heard>,
) {
    let begin = || {
        if let Some(old) = superseded {
            emitter.preparing(Preparation::FinishingPrevious);
            let _ = old.stop().join();
        }
        emitter.preparing(Preparation::Starting);
        let walks = emitter.clone();
        let progress: Progress = Arc::new(move |name: &FolderName, files: u64| {
            if files == 1 || files.is_multiple_of(500) {
                walks.preparing(Preparation::ReadingFolder {
                    name: name.as_str().to_owned(),
                    files,
                });
            }
        });
        begin(stop, &progress)
    };
    let end = attend::converse(begin, stop, page, heard, |update| emitter.emit(update));
    emitter.ended(end, heard);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_successor_keeps_its_review_and_hears_only_words_given_back() {
        let held = Held {
            folder: std::path::PathBuf::from("folder"),
            report: crate::wire::WindowReport {
                files: vec![],
                unreadable: vec![],
            },
        };
        let review = Review(Mutex::new([(0.into(), held)].into()));
        let failure = ConversationUpdate::Events {
            events: vec![DesktopEvent::Failure {
                message: "lost".into(),
            }],
        };
        let folders = ConversationUpdate::Folders { tenures: vec![] };
        assert!(!admit(false, &review, &failure));
        assert!(!admit(false, &review, &folders));
        assert!(!review.0.lock_ignore_poison().is_empty());
        let back = ConversationUpdate::Back {
            texts: vec!["typed".into()],
            why: None,
        };
        assert!(admit(false, &review, &back));
        assert!(admit(true, &review, &failure));
        assert!(review.0.lock_ignore_poison().is_empty());
    }
}
