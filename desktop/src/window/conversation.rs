//! A conversation publishes only while it has the window.

use exarch::account_store::AccountStore;
use ral_core::path::{spelled, walk_dir};
use std::sync::{Arc, Mutex, mpsc};

use super::state::{Accounts, CurrentConversation, Handle};
use crate::assistant::attend::{self, End, InboxMessage, Location, Request};
use crate::assistant::starting;
use crate::desktop_app::{DesktopApp, RuntimeMode, StartOptions};
use crate::page::messages::{
    Choice, ChosenFolder, ConversationEvent, ConversationRow, ConversationUpdate, ElsewhereRow,
    FolderChange, FolderRequestId, JobId, ModelMenu, PickedFolder, ProductBootstrap,
    ProductCapabilities, Profile, SignInServiceInfo, folder_label,
};
use exarch::app::EXARCH;
use exarch::exarchates;
use exarch::product::Shells;
use exarch::provider::{ProviderStores, Tuning, oauth};
use exarch::record::{Picture, UserMessage};
use exarch::window::{self, Opening, PickByName};
use ral_core::sync::LockExt;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter as _, Manager, State};

/// Publishes only while its attempt has the slot, but for words given back.
#[derive(Clone)]
pub(crate) struct Emitter {
    app: AppHandle,
    slot: Arc<Mutex<Option<Handle>>>,
    attempt: String,
}

impl Emitter {
    #[allow(
        clippy::significant_drop_tightening,
        reason = "looking at the slot and publishing must be atomic"
    )]
    fn emit(&self, update: ConversationUpdate) {
        let held = self.slot.lock_ignore_poison();
        if admit(registered(&held, &self.attempt).is_ok(), &update) {
            publish(&self.app, &self.attempt, update);
        }
    }

    /// Gives back the words still asked, clears the slot and publishes the end, in one critical
    /// section: words are asked under the same lock, so none is lost.
    #[allow(
        clippy::significant_drop_tightening,
        reason = "the slot must stay held across the emit, not just the take, so a successor can never claim it between clearing and announcing"
    )]
    fn ended(&self, end: End, incoming: &mpsc::Receiver<InboxMessage>) {
        let mut held = self.slot.lock_ignore_poison();
        let messages = attend::words_in(incoming);
        if !messages.is_empty() {
            let why = end.why_unsent().map(str::to_owned);
            let back = ConversationUpdate::Back { messages, why };
            publish(&self.app, &self.attempt, back);
        }
        if registered(&held, &self.attempt).is_ok() {
            *held = None;
            let explained = !matches!(end, End::Unknown);
            publish(
                &self.app,
                &self.attempt,
                ConversationUpdate::Ended { explained },
            );
        }
    }
}

/// Whether to publish `update`. `owned`: the slot is still this conversation's.
const fn admit(owned: bool, update: &ConversationUpdate) -> bool {
    // Words are the user's, whoever has the slot now.
    owned || matches!(update, ConversationUpdate::Back { .. })
}

fn publish(app: &AppHandle, attempt: &str, update: ConversationUpdate) {
    let _ = app.emit(
        crate::page::ipc::CONVERSATION_EVENT,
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
        .map(|picked| {
            // Show the resolved folder, not the link used to select it.
            let path = (spelled(&picked).ok())
                .and_then(|at| walk_dir(&at).ok())
                .map_or(picked, |dir| dir.real().as_path().to_path_buf());
            PickedFolder {
                label: folder_label(&path),
                path,
            }
        })
        .collect()
}

/// Async: probing for the guest image must not stall the window.
#[tauri::command(async)]
pub(crate) fn bootstrap(desktop: State<'_, &'static DesktopApp>) -> ProductBootstrap {
    let product = &desktop.product;
    ProductBootstrap {
        product: product.app.name().to_string(),
        name: product.name.to_string(),
        tagline: desktop.tagline.to_string(),
        profiles: desktop
            .profiles
            .iter()
            .copied()
            .map(Profile::from)
            .collect(),
        logins: desktop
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
        vm_unavailable: product.machine().err(),
        capabilities: ProductCapabilities {
            live_pages: desktop.live_pages,
            mid_session_model_switch: desktop.mid_session_model_switch,
            runtime_choice: !matches!(product.shells, Shells::MachineOnly),
        },
        // A file that cannot be read has stopped the accounts, which say why.
        places: (with_places(&desktop).and_then(|()| window::places())).unwrap_or_default(),
    }
}

#[tauri::command]
pub(crate) fn list_models(
    app: AppHandle,
    accounts: State<'_, Accounts>,
) -> Result<ModelMenu, String> {
    let stores = accounts.resolved()?;
    let instant = crate::assistant::menu::menu(&stores.store);
    super::accounts::refresh_menu_async(&app, stores.clone());
    Ok(instant)
}

/// The model last chosen for a draft whose first folder is `folder`. Async: admitting it reads
/// the disk.
#[tauri::command(async)]
pub(crate) fn remembered_model(
    desktop: State<'_, &'static DesktopApp>,
    folder: Option<PathBuf>,
) -> Option<Choice> {
    let last = desktop.product.remembered(folder.as_deref())?;
    Some(Choice {
        account: last.provider,
        model: last.model,
        effort: None,
        via: last.via,
    })
}

/// `attempt` is new for each and correlates its updates; it grants no authority. A conversation
/// that this one replaces is left.
#[tauri::command]
pub(crate) fn start_conversation(
    app: AppHandle,
    folders: Vec<ChosenFolder>,
    choice: Choice,
    options: StartOptions,
    attempt: String,
) -> Result<(), String> {
    let location = Location::Here(options.runtime);
    converse(app, location, attempt, move |stores, notify| {
        starting::begin(options, &folders, stores, choice, notify)
    })
}

/// The places are exarch's own, so another app's page is not to have one dialled.
fn with_places(desktop: &DesktopApp) -> Result<(), String> {
    ((desktop.product.app == EXARCH).then_some(()))
        .ok_or_else(|| format!("{} opens no conversation elsewhere.", desktop.product.name))
}

/// The exarchates that live at `place`. Async: it waits for the place.
#[tauri::command(async)]
pub(crate) fn list_elsewhere(
    desktop: State<'_, &'static DesktopApp>,
    place: String,
) -> Result<Vec<ElsewhereRow>, String> {
    with_places(&desktop)?;
    let exarchates = window::elsewhere(&place)?;
    Ok(exarchates.into_iter().map(ElsewhereRow::from).collect())
}

/// As `start_conversation`, with the exarchate of the folder `run`, or of that name in the list of
/// `place`; the `options` are its row's.
#[tauri::command]
pub(crate) fn open_conversation(
    app: AppHandle,
    desktop: State<'_, &'static DesktopApp>,
    place: Option<String>,
    run: String,
    options: StartOptions,
    attempt: String,
) -> Result<(), String> {
    let Some(place) = place else {
        let machine = options.runtime == RuntimeMode::Vm;
        let location = Location::Here(options.runtime);
        return converse(app, location, attempt, move |stores, notify| {
            window::reopen(&run, machine, &stores.store, notify)
        });
    };
    with_places(&desktop)?;
    let location = Location::Elsewhere {
        place: place.clone(),
        run: run.clone(),
    };
    converse(app, location, attempt, move |_, notify| {
        window::reach(&place, &run, notify)
    })
}

/// Give the slot to a conversation with what `begin` opens, on a thread of its own.
fn converse(
    app: AppHandle,
    location: Location,
    attempt: String,
    begin: impl FnOnce(&ProviderStores, Box<dyn Fn() + Send + Sync>) -> Result<Opening, String>
    + Send
    + 'static,
) -> Result<(), String> {
    let stores = app.state::<Accounts>().resolved()?.clone();
    let desktop = *app.state::<&'static DesktopApp>();
    let slot = Arc::clone(&app.state::<CurrentConversation>().0);

    let emitter = Emitter {
        app,
        slot: Arc::clone(&slot),
        attempt: attempt.clone(),
    };
    let (page, incoming) = mpsc::channel();
    let handle = Handle {
        attempt: attempt.clone(),
        page: page.clone(),
    };
    let superseded = slot.lock_ignore_poison().replace(handle);
    if let Some(old) = superseded {
        // One that no longer hears is already winding down.
        let _ = old.ask(Request::Leave);
    }
    let talk = move || {
        let notify = move || drop(page.send(InboxMessage::WindowEvent));
        let publish = |update| emitter.emit(update);
        let begin = || begin(&stores, Box::new(notify));
        let end = attend::converse(begin, desktop, location, &incoming, publish);
        emitter.ended(end, &incoming);
    };
    let spawned = std::thread::Builder::new().spawn(talk);
    spawned.map(drop).map_err(|why| {
        let _ = slot
            .lock_ignore_poison()
            .take_if(|held| held.attempt == attempt);
        format!("The conversation cannot begin, for want of a thread: {why}")
    })
}

/// The exarchates that this app began, the last used first. Async: it reads their logs.
#[tauri::command(async)]
pub(crate) fn list_conversations(
    desktop: State<'_, &'static DesktopApp>,
) -> Result<Vec<ConversationRow>, String> {
    let entries = exarchates::of_app(&desktop.product)?;
    Ok(entries.into_iter().map(ConversationRow::from).collect())
}

/// End the exarchate of the folder `run`, whether or not this window is on it; what went wrong in
/// that, if anything.
#[tauri::command(async)]
pub(crate) fn close_conversation(
    desktop: State<'_, &'static DesktopApp>,
    run: String,
) -> Result<String, String> {
    window::dissolve(desktop.product.app, &run)
        .map(|(trouble, _)| trouble)
        .map_err(|why| format!("It could not be closed: {why}"))
}

#[tauri::command(async)]
pub(crate) fn remove_conversation(run: String) -> Result<(), String> {
    exarchates::remove(&run)
}

/// Save into Downloads the file `name` given in the folder `run`; the name it was saved under.
#[tauri::command(async)]
pub(crate) fn save_file(app: AppHandle, run: String, name: String) -> Result<String, String> {
    let downloads = app.path().download_dir().map_err(|_| {
        "This computer does not say where your Downloads folder is. On Linux, install \
         xdg-user-dirs, run `xdg-user-dirs-update`, and press Save again."
    })?;
    exarchates::save(&run, &name, &downloads)
}

/// How long one that begins from now on stays open with no window and nothing to do, which `idle`
/// sets if given.
#[tauri::command(async)]
pub(crate) fn keep_open(
    desktop: State<'_, &'static DesktopApp>,
    account_store: State<'_, AccountStore>,
    idle: Option<String>,
) -> Result<String, String> {
    account_store.keep_open(desktop.product.exarchate_idle, idle.as_deref())
}

#[tauri::command]
pub(crate) fn switch_model(
    state: State<'_, CurrentConversation>,
    desktop: State<'_, &'static DesktopApp>,
    attempt: String,
    choice: Choice,
) -> Result<(), String> {
    if !desktop.mid_session_model_switch {
        return Err(format!(
            "{} does not support switching models mid-session.",
            desktop.product.name
        ));
    }
    let named = PickByName {
        account: choice.account,
        model: choice.model,
        via: choice.via,
        tuning: Tuning::at(choice.effort.as_deref())?,
    };
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Request::Model(named))
}

/// The worker winds down, still publishing to `attempt` until it releases the slot; a start
/// meanwhile supersedes it. One already replaced or gone has nothing to end. If it `goes_on`, only
/// this window leaves it.
#[tauri::command]
pub(crate) fn end_conversation(
    state: State<'_, CurrentConversation>,
    attempt: String,
    goes_on: bool,
) {
    let held = state.0.lock_ignore_poison();
    let ask = if goes_on {
        Request::Leave
    } else {
        Request::End
    };
    let _ = registered(&held, &attempt).and_then(|handle| handle.ask(ask));
}

/// Queued behind everything sent before it; its outcome carries `request`.
#[tauri::command]
pub(crate) fn change_folder(
    state: State<'_, CurrentConversation>,
    attempt: String,
    request: FolderRequestId,
    change: FolderChange,
) -> Result<(), String> {
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Request::Change(request, change))
}

#[tauri::command]
pub(crate) fn send_message(
    state: State<'_, CurrentConversation>,
    attempt: String,
    message: UserMessage,
) -> Result<(), String> {
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Request::Send(message))
}

/// The picture in a pasted file, made to fit a message. Async: that must not stall the window.
#[tauri::command(async)]
pub(crate) fn fit_picture(request: tauri::ipc::Request<'_>) -> Result<Picture, String> {
    let tauri::ipc::InvokeBody::Raw(file) = request.body() else {
        return Err("A pasted picture is sent as the bytes of its file, not as JSON.".into());
    };
    Picture::from_pasted_file(file)
}

#[tauri::command]
pub(crate) fn stop_job(
    state: State<'_, CurrentConversation>,
    attempt: String,
    job: JobId,
) -> Result<(), String> {
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Request::Stop(job))
}

#[tauri::command]
pub(crate) fn recall_queued(
    state: State<'_, CurrentConversation>,
    attempt: String,
) -> Result<(), String> {
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Request::Recall)
}

/// A `rewound` event says when it is made, an error in the transcript when the assistant
/// refuses it.
#[tauri::command]
pub(crate) fn rewind(
    state: State<'_, CurrentConversation>,
    attempt: String,
    turn: u64,
) -> Result<(), String> {
    registered(&state.0.lock_ignore_poison(), &attempt)?.ask(Request::Rewind(turn))
}

/// The conversation that has the slot, if it is `attempt`'s.
#[allow(clippy::ref_option, reason = "the slot itself, as its lock lends it")]
fn registered<'a>(held: &'a Option<Handle>, attempt: &str) -> Result<&'a Handle, String> {
    let handle = held
        .as_ref()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_successor_hears_only_words_given_back() {
        let failure = ConversationUpdate::Failure {
            message: "lost".into(),
        };
        let folders = ConversationUpdate::Folders { folders: vec![] };
        assert!(!admit(false, &failure));
        assert!(!admit(false, &folders));
        let back = ConversationUpdate::Back {
            messages: vec!["typed".into()],
            why: None,
        };
        assert!(admit(false, &back));
        assert!(admit(true, &failure));
    }
}
