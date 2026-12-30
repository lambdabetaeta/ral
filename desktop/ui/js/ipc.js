const TAURI = globalThis.__TAURI__;
const invoke = TAURI ? TAURI.core.invoke : () => Promise.reject(new Error("not running in the app"));
const listen = TAURI ? TAURI.event.listen : () => Promise.resolve(() => {});

// The sealed origin live pages run in; window/live.rs serves it.
export const LIVE_FRAME_URL = TAURI ? TAURI.core.convertFileSrc("", "ral-live") : "about:blank";

/** @returns {Promise<import("./bindings/ProductBootstrap.ts").ProductBootstrap>} */
export function bootstrap() {
  return invoke("bootstrap");
}

/** Empty when the chooser was cancelled. @returns {Promise<import("./bindings/PickedFolder.ts").PickedFolder[]>} */
export function chooseFolders() {
  return invoke("choose_folders");
}

/** @returns {Promise<import("./bindings/ModelMenu.ts").ModelMenu>} */
export function listModels() {
  return invoke("list_models");
}

/** @param {string | null} folder @returns {Promise<import("./bindings/Choice.ts").Choice | null>} */
export function rememberedModel(folder) {
  return invoke("remembered_model", { folder });
}

/** @param {import("./bindings/ChosenFolder.ts").ChosenFolder[]} folders @param {import("./bindings/Choice.ts").Choice} choice @param {import("./bindings/StartOptions.ts").StartOptions} options @param {string} attempt @returns {Promise<void>} */
export function startConversation(folders, choice, options, attempt) {
  return invoke("start_conversation", { folders, choice, options, attempt });
}

/** @param {string} attempt @param {import("./bindings/Choice.ts").Choice} choice @returns {Promise<void>} */
export function switchModel(attempt, choice) {
  return invoke("switch_model", { attempt, choice });
}

/** Lets go of the conversation, which `goesOn` by itself or ends. @param {string} attempt @param {boolean} goesOn @returns {Promise<void>} */
export function endConversation(attempt, goesOn) {
  return invoke("end_conversation", { attempt, goesOn });
}

/** Those this app began, the last used first. @returns {Promise<import("./bindings/ConversationRow.ts").ConversationRow[]>} */
export function listConversations() {
  return invoke("list_conversations");
}

/** May take 20 s, for it dials another machine.
 * @param {string} place @returns {Promise<import("./bindings/ElsewhereRow.ts").ElsewhereRow[]>} */
export function listElsewhere(place) {
  return invoke("list_elsewhere", { place });
}

/** As `startConversation`, leaving the one before. @param {string | null} place @param {string} run @param {import("./bindings/StartOptions.ts").StartOptions} options @param {string} attempt @returns {Promise<void>} */
export function openConversation(place, run, options, attempt) {
  return invoke("open_conversation", { place, run, options, attempt });
}

/** Of one here. May take half a minute; what went wrong, or empty. @param {string} run @returns {Promise<string>} */
export function closeConversation(run) {
  return invoke("close_conversation", { run });
}

/** Only of one here that is not open. @param {string} run @returns {Promise<void>} */
export function removeConversation(run) {
  return invoke("remove_conversation", { run });
}

/** Into Downloads; answers with the name it was saved under. @param {string} run @param {string} name @returns {Promise<string>} */
export function saveFile(run, name) {
  return invoke("save_file", { run, name });
}

/** `null` reads the setting, else sets it. @param {string | null} idle @returns {Promise<string>} */
export function keepOpen(idle) {
  return invoke("keep_open", { idle });
}

/** Queued behind everything sent before it; answered by a `folder_changed` carrying `request`.
 * @param {string} attempt @param {import("./bindings/FolderRequestId.ts").FolderRequestId} request
 * @param {import("./bindings/FolderChange.ts").FolderChange} change @returns {Promise<void>} */
export function changeFolder(attempt, request, change) {
  return invoke("change_folder", { attempt, request, change });
}

/** The picture in a pasted file, made to fit a message.
 * @param {File} file @returns {Promise<import("./pictures.js").Picture>} */
export async function fitPicture(file) {
  if (file.size > 64 << 20) throw "The file has more than 64 MiB: copy a screenshot of the part that matters.";
  return invoke("fit_picture", await file.arrayBuffer());
}

/** @param {string} attempt @param {import("./pictures.js").UserMessage} message @returns {Promise<void>} */
export function sendMessage(attempt, message) {
  return invoke("send_message", { attempt, message });
}

/** Messages it takes back come as `back`.
 * @param {string} attempt @param {import("./bindings/JobId.ts").JobId} job @returns {Promise<void>} */
export function stopJob(attempt, job) {
  return invoke("stop_job", { attempt, job });
}

/** The queued messages come as `back`. @param {string} attempt @returns {Promise<void>} */
export function recallQueued(attempt) {
  return invoke("recall_queued", { attempt });
}

/** Queued behind everything sent before it; the message comes `back` once it is made, and a line
 * says why if the assistant refuses it. Until then a message is given back, not queued.
 * @param {string} attempt @param {number} turn @returns {Promise<void>} */
export function rewind(attempt, turn) {
  return invoke("rewind", { attempt, turn });
}

/** @param {string} url @returns {Promise<void>} */
export function openUrl(url) {
  return invoke("open_url", { url });
}

/** @param {string} src @returns {Promise<import("./bindings/RalToken.ts").RalToken[]>} */
export function ralTokens(src) {
  return invoke("highlight_ral", { src });
}

/** @param {boolean} [anew] @returns {Promise<import("./bindings/AccountList.ts").AccountList>} */
export function listAccounts(anew = false) {
  return invoke("list_accounts", { anew });
}

/** @param {string} account @param {string} endpoint @param {string} key @returns {Promise<import("./bindings/AccountList.ts").AccountList>} */
export function saveKey(account, endpoint, key) {
  return invoke("save_key", { account, endpoint, key });
}

/** @param {string} account @returns {Promise<import("./bindings/AccountList.ts").AccountList>} */
export function forgetKey(account) {
  return invoke("forget_key", { account });
}

/** @param {{name: string, endpoint: string, protocol: string, key: string | null}} endpoint @returns {Promise<import("./bindings/AccountList.ts").AccountList>} */
export function saveEndpoint(endpoint) {
  return invoke("save_endpoint", endpoint);
}

/** @param {string} account @returns {Promise<import("./bindings/AccountList.ts").AccountList>} */
export function forgetEndpoint(account) {
  return invoke("forget_endpoint", { account });
}

/** A new account when `account` is null, else that signed-in account again.
 * @param {import("./bindings/SignInService.ts").SignInService} service @param {import("./bindings/SignInMethod.ts").SignInMethod | null} method
 * @param {string | null} account @returns {Promise<void>} */
export function signIn(service, method, account) {
  return invoke("sign_in", { service, method, account });
}

/** @returns {Promise<void>} */
export function cancelSignIn() {
  return invoke("cancel_sign_in");
}

/** @template T @param {string} name @returns {(call: (payload: T) => void) => Promise<() => void>} */
const on = (name) => (call) => listen(name, (event) => call(event.payload));

/** @type {ReturnType<typeof on<import("./bindings/ConversationEvent.ts").ConversationEvent>>} */
export const onConversationEvent = on("desktop:conversation-event");

/** @type {ReturnType<typeof on<import("./bindings/ModelMenu.ts").ModelMenu>>} */
export const onModelsRefreshed = on("desktop:models-refreshed");

/** @type {ReturnType<typeof on<import("./bindings/SignInStep.ts").SignInStep>>} */
export const onSignInStep = on("desktop:sign-in-step");

/** @type {ReturnType<typeof on<import("./bindings/SignInDone.ts").SignInDone>>} */
export const onSignInDone = on("desktop:sign-in-done");
