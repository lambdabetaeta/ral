import { $, show, screens, actionButton, span } from "./dom.js";
import { acceptsUpdate, advance } from "./attempt.js";
import { confirmDialog, transcriptEl } from "./core.js";
import {
  startConversation,
  switchModel,
  endConversation,
  sendMessage,
  fitPicture,
  stopJob,
  recallQueued,
  rewind,
  changeFolder,
  chooseFolders,
  openUrl,
  openConversation,
  onConversationEvent,
  rememberedModel,
} from "./ipc.js";
import { setStatus } from "./status.js";
import {
  addSystemMessage,
  addNotice,
  resetDocument,
  clearOpenDial,
  dropUnfinished,
  setThinking,
  setPreparing,
  rewindTo,
} from "./chat-document.js";
import { onDesktopEvent, onRewind } from "./projector.js";
import { chipNote, chips, notice, settle } from "./folders.js";
import { cannotStart, holdsReadOnly, product, readOnly, runtimeNames } from "./product.js";
import { getModelMenu, onModelMenu, rememberedOr, sees } from "./model-menu.js";
import { renderPictures } from "./pictures.js";
import { onPick, renderPickers, resolve } from "./pickers.js";
import { showSplash } from "./splash.js";
import { noModel } from "./welcome.js";
import { openAccounts } from "./accounts.js";
import { askPlace, hold, inHand, keyOf, leaf, refreshList } from "./conversations.js";

/** @typedef {import("./bindings/ChosenFolder.ts").ChosenFolder} ChosenFolder */
/** @typedef {import("./bindings/Choice.ts").Choice} Choice */
/** @typedef {import("./bindings/ConversationRow.ts").ConversationRow} ConversationRow */
/** @typedef {import("./bindings/Opening.ts").Opening} Opening */
/** @typedef {import("./bindings/StartOptions.ts").StartOptions} StartOptions */
/** @typedef {import("./bindings/SharedFolderDto.ts").SharedFolderDto} SharedFolderDto */
/** @typedef {import("./bindings/FolderChange.ts").FolderChange} FolderChange */
/** @typedef {import("./bindings/FolderOutcome.ts").FolderOutcome} FolderOutcome */
/** @typedef {import("./folders.js").Pending} Pending */
/** @typedef {import("./folders.js").Chip} Chip */
/** @typedef {import("./folders.js").Drafted} Drafted */
/** @typedef {import("./pickers.js").Mode} Mode */
/** @typedef {import("./pictures.js").Picture} Picture */
/** @typedef {import("./pictures.js").UserMessage} UserMessage */

/** The folders the draft shares, as chosen; its session starts with them. */
/** @type {Drafted[]} */
let draft = [];
/** The model selected for the draft or the active conversation. */
/** @type {Choice | null} */
let choice = null;
// `enterDraft` sets it before the conversation screen shows.
/** @type {StartOptions} */
let startOptions;
/** The model remembered for the draft's first folder. */
/** @type {Choice | null} */
let remembered = null;
/** A pick in this draft outranks what is remembered. */
let choseModel = false;
// Numbers the questions, so that only the latest one's answer is taken.
let recalls = 0;
/** @type {SharedFolderDto[]} */
let sharedFolders = [];
/** Changes sent and not answered. */
/** @type {Pending[]} */
let pending = [];
// Never reused, so an outcome can only answer the request that carried its number.
let requests = 0;
/** The attempt a new draft left, which the shell holds until the next one starts: its failures are still told. */
/** @type {string | null} */
let left = null;
/** What is written and not sent in each inactive conversation, by its key. The draft uses the empty one. */
/** @type {Map<string, Required<UserMessage>>} */
const boxes = new Map();
/** The pictures of the box in hand, whose words are in the field; never changed in place. @type {Picture[]} */
let pictures = [];
/** Those that the strip shows. */
let drawn = pictures;
/** The most that go with one message. */
const MOST_PICTURES = 4;
/** The attempts in which files were pasted that are not pictures yet, the oldest first. @type {string[]} */
const fitting = [];
/** Why words came back to a box whose conversation was not open, to be said once it is. @type {Map<string, string[]>} */
const whys = new Map();
/** The key of the conversation that an attempt is on, once it has one. @type {Map<string, string>} */
const runs = new Map();
/** Of the conversation in the window, if it is elsewhere: why there is no link, and what its own accounts offer.
 * @type {{ place: string, away: string | null, menu: import("./bindings/ModelMenu.ts").ModelMenu | null } | null} */
let elsewhere = null;

/** @typedef {import("./attempt.js").Attempt} Attempt */
/** @typedef {import("./attempt.js").Action} Action */
/** No session exists until the first Send.
 * @type {Attempt} */
const DRAFT = { attempt: "", phase: "draft" };
/** @type {Attempt} */
let assistant = DRAFT;
/** @type {string[]} */
let queued = [];

/** @param {Attempt} next */
function become(next) {
  assistant = next;
  refreshControls();
  refreshBar();
  renderFolders();
}

/** @param {Action} action */
function transition(action) {
  const next = advance(assistant, action);
  if (!next) return false;
  become(next);
  return true;
}

const isDraft = () => assistant.phase === "draft";

/** A draft takes a message too: its first Send starts the session. */
function canCompose() {
  if (isDraft()) return !cannotStart();
  return assistant.phase === "accepted" || assistant.phase === "ready";
}

function busy() {
  return (assistant.phase === "accepted" || assistant.phase === "ready") && assistant.job !== null;
}

/** The model the draft would use if started now. */
const draftChoice = () => resolve(getModelMenu(), rememberedOr(getModelMenu(), remembered, choice));

/** Asks what was last chosen where the draft's session would run. */
async function askRemembered() {
  const asked = ++recalls;
  remembered = null;
  if (choseModel) return;
  let found = null;
  try {
    found = await rememberedModel(draft[0]?.folder.path ?? null);
  } catch (err) {
    addSystemMessage(String(err));
  }
  if (asked !== recalls || !isDraft() || choseModel) return;
  remembered = found;
  refreshControls();
}

/** @param {StartOptions} options */
function describeRuntime({ runtime, profile }) {
  const label = product.profiles.find((p) => p.id === profile)?.label;
  return label ? `${runtimeNames[runtime]} · ${label}` : runtimeNames[runtime];
}

/** Whether the session holds `folder` read-only: by its own choice where that holds, or by the profile, which the shell enforces.
 * @param {ChosenFolder} folder */
const confined = ({ read_only }) => (read_only && holdsReadOnly(startOptions)) || readOnly(startOptions);

/** @param {StartOptions} options */
function configure(options) {
  startOptions = options;
  $("add-writable").hidden = readOnly(options);
  $("add-read-only").hidden = !holdsReadOnly(options);
}

/** Opens a draft carrying `folders` and `picked`; the session starts at its first Send.
 * @param {StartOptions} options @param {Drafted[]} folders @param {Choice | null} picked */
export function enterDraft(options, folders, picked) {
  configure(options);
  draft = folders;
  choice = picked;
  become(DRAFT);
  show("conversation");
  askRemembered();
}

/** Leaves the conversation for a draft; what its ending reports afterwards stays shown. */
function clearConversation() {
  hold(null);
  // Its models are not this computer's.
  if (elsewhere) elsewhere = choice = null;
  sharedFolders = [];
  pending = [];
  choseModel = false;
  setStatus("");
  showEnding(null);
  resetDocument();
  renderQueue([]);
  become(DRAFT);
}

/** Begins an attempt with what `send` asks of the shell; the attempt once accepted, null if it
 * failed (the reason said) or was superseded meanwhile.
 * @param {string} wait @param {(attempt: string) => Promise<void>} send @returns {Promise<string | null>} */
async function launch(wait, send) {
  const attempt = crypto.randomUUID();
  become({ attempt, phase: "starting" });
  setPreparing(wait);
  try {
    await send(attempt);
    // Accepted messages queue until boot; acceptance is not readiness, and the opening may come first.
    transition({ attempt, type: "accepted" });
    return acceptsUpdate(assistant, attempt) ? attempt : null;
  } catch (err) {
    if (transition({ attempt, type: "ended" })) {
      settleJob();
      addSystemMessage(String(err));
    }
    return null;
  }
}

/** Starts the session the draft describes. @param {Choice} picked */
function startDraft(picked) {
  choice = picked;
  const folders = draft.map(({ folder }) => ({ ...folder, read_only: confined(folder) }));
  return launch(startOptions.runtime === "vm" ? "Starting the machine…" : "Starting the assistant…",
    (attempt) => startConversation(folders, picked, startOptions, attempt));
}

/** A draft in the machine, or the splash where there is a choice. @param {Drafted[]} folders */
export function freshDraft(folders) {
  if (product.capabilities.runtime_choice) showSplash(folders, choice);
  else enterDraft({ runtime: "vm", profile: null }, folders, choice);
}

/** Puts away what stands in the message box, for what stood in that of `key`. @param {string | null} key */
function swapBox(key) {
  const field = /** @type {HTMLTextAreaElement} */ ($("message"));
  boxes.set(inHand ?? "", { text: field.value, pictures });
  ({ text: field.value, pictures } = boxes.get(key ?? "") ?? { text: "", pictures: [] });
  boxes.delete(key ?? "");
}

/** What is written in a removed conversation goes with it, a picture still being prepared too. @param {string} key */
export function forget(key) {
  fits = fits.then(() => void boxes.delete(key));
}

/** Leaves the conversation in hand, which goes on by itself, for a new draft. It shares nothing of
 * the last one's, but for the folders of one that never opened. */
export function newConversation() {
  if (isDraft()) {
    if (screens.conversation.classList.contains("active")) $("message").focus();
    return;
  }
  const folders = sharedFolders.length === 0 ? draft : [];
  left = assistant.attempt;
  swapBox(null);
  clearConversation();
  freshDraft(folders);
  endConversation(left, true);
}

/** @param {Pick<ConversationRow, "run" | "options" | "open">} row @param {string | null} [place] */
export function openRow({ run, options, open }, place = null) {
  const key = place === null ? run : keyOf(place, run);
  if (key === inHand && assistant.phase !== "ended") {
    $("message").focus();
    return;
  }
  configure(options);
  draft = [];
  swapBox(key);
  clearConversation();
  if (place !== null) elsewhere = { place, away: null, menu: null };
  choice = null;
  hold(key);
  show("conversation");
  launch(options.runtime === "vm" && !open ? "Starting the machine…" : "Opening…",
    (attempt) => {
      runs.set(attempt, key);
      return openConversation(place, run, options, attempt);
    });
}

/** Whether the attempt is `key`'s and has a window on it. @param {string} key */
export const holds = (key) => key === inHand && assistant.phase === "ready";

export const endHeld = () => endConversation(assistant.attempt, false);

function settleJob() {
  dropUnfinished();
  clearOpenDial();
  setThinking(false);
  setPreparing(null);
  setStatus("");
}

// Composer enablement must not overwrite the shell's current status narration.
function refreshControls() {
  // A draft starts with what its pickers show, so a later listing cannot change it unseen.
  if (isDraft()) choice = draftChoice() ?? choice;
  const field = /** @type {HTMLTextAreaElement} */ ($("message"));
  // A box that is disabled loses the keyboard, so not for the moment of a start.
  field.disabled = !canCompose() && assistant.phase !== "starting";
  field.placeholder = busy() ? "Queue a follow-up…" : "What would you like done?";
  const why = whyUnsendable();
  // Untouched when it says the same, so it is not announced again.
  if ($("composer-note").textContent !== why) $("composer-note").textContent = why;
  if (drawn !== pictures) renderPictures(drawn = pictures, removePicture);
  /** @type {HTMLButtonElement} */ ($("send")).disabled = !canCompose() || why !== "";
  $("stop").hidden = !busy();
  refreshRewind();
  renderPickers(elsewhere ? elsewhere.menu : getModelMenu(), choice, pickerMode());
}

/** Why the box in hand cannot be sent as it is, or "". */
function whyUnsendable() {
  if (fitting.some((attempt) => boxShows(keyOfAttempt(attempt)))) return "Preparing the picture…";
  const count = pictures.length;
  if (count && choice && !sees(elsewhere ? elsewhere.menu : getModelMenu(), choice)) {
    const other = isDraft() || product.capabilities.mid_session_model_switch
      ? "choose another model above" : "begin a new conversation with another model";
    return `${choice.model} cannot see pictures: ${other}, or remove the picture${count === 1 ? "" : "s"}.`;
  }
  return count > MOST_PICTURES ? `At most ${MOST_PICTURES} pictures go with a message: remove ${count - MOST_PICTURES}.` : "";
}

/** @param {number} index */
function removePicture(index) {
  pictures = pictures.toSpliced(index, 1);
  refreshControls();
}

/** Offered only where the shell would take it: a live session, no job, nothing waiting. */
function refreshRewind() {
  transcriptEl.classList.toggle("rewindable", !isDraft() && canCompose() && !busy() && queued.length === 0);
}

/** @param {number} turn */
async function requestRewind(turn) {
  const attempt = assistant.attempt;
  const confirmed = await confirmDialog("The conversation from this message on leaves the assistant's " +
    "memory, and the message returns to the composer to edit. Files it changed stay as they are.",
  { title: "Rewind to before this message?", kind: "warning", okLabel: "Rewind", cancelLabel: "Keep" });
  if (!confirmed || assistant.attempt !== attempt) return;
  await heed(attempt, rewind(attempt, turn));
}

/** Updates report command outcomes. This handler reports only submission failures.
 * @param {string} attempt @param {Promise<void>} sent */
async function heed(attempt, sent) {
  try {
    await sent;
  } catch (err) {
    if (assistant.attempt === attempt) addSystemMessage(String(err));
  }
}

onRewind(requestRewind);

/** The shell made a rewind: the transcript is cut, and a prompt this window asked back returns for editing.
 * @param {number} turn @param {boolean} asked */
function rewound(turn, asked) {
  const prompt = rewindTo(turn);
  if (asked && prompt !== null) giveBack(inHand ?? "", [prompt]);
}

/** @returns {Mode} */
function pickerMode() {
  if (isDraft()) return "draft";
  // An opening is known exactly when the attempt is ready.
  return assistant.phase === "ready" && product.capabilities.mid_session_model_switch ? "switch" : "locked";
}

/** A draft shows the welcome and, with a splash behind it, the way back; a session, neither.
 * One elsewhere says its place, or why there is no link, and offers no accounts.
 * Where the VM was offered and cannot run, a session names its runtime, with that reason. */
function refreshBar() {
  const drafting = isDraft();
  const returns = drafting && product.capabilities.runtime_choice;
  const vmMissed = product.capabilities.runtime_choice && product.vm_unavailable !== null;
  const label = describeRuntime(startOptions);
  $("welcome").hidden = !drafting;
  $("topbar-end").hidden = elsewhere !== null;
  const line = $("convo-place");
  const said = elsewhere ? elsewhere.away ?? `at ${elsewhere.place}` : "";
  // Untouched when it says the same, so it is not announced again.
  if (line.textContent !== said) line.textContent = line.title = said;
  line.classList.toggle("away", elsewhere !== null && elsewhere.away !== null);
  const tag = $("runtime-tag");
  tag.hidden = returns || !vmMissed;
  tag.textContent = label;
  tag.title = product.vm_unavailable ?? "";
  const back = $("runtime-back");
  back.hidden = !returns;
  back.textContent = label;
}

/** @param {Choice} next */
async function pick(next) {
  if (isDraft()) {
    if (next.account !== choice?.account || next.model !== choice.model) {
      remembered = null;
      choseModel = true;
    }
    choice = next;
    refreshControls();
    return;
  }
  const attempt = assistant.attempt;
  // The pickers show the model in force; a switch shows once the agent reports making it.
  refreshControls();
  await heed(attempt, switchModel(attempt, next));
}

onPick(pick);
onModelMenu(refreshControls);
$("runtime-back").addEventListener("click", () => showSplash(draft, choice));

// Send raw links to the shell for scheme checks; never navigate the conversation webview.
$("transcript").addEventListener("click", (e) => {
  if (!(e.target instanceof Element)) return;
  const anchor = e.target.closest("a[href]");
  if (!anchor) return;
  e.preventDefault();
  const href = anchor.getAttribute("href");
  if (href) openUrl(href).catch((err) => addSystemMessage(String(err)));
});

/** @param {Opening} opening */
function syncConfirmedChoice({ account, model, effort, via }) {
  choice = { account, model, effort, via };
  refreshControls();
}

/** @param {import("./bindings/ConversationUpdate.ts").ConversationUpdate} update */
function heardLeft(update) {
  if (update.type !== "events") return;
  for (const event of update.events) {
    if (event.type === "failure") addSystemMessage(`In the conversation before: ${event.message}`);
  }
}

onConversationEvent(({ attempt, update }) => {
  // Of any attempt: these change what the list shows.
  if (["opening", "job_began", "job_done"].includes(update.type)) refreshList();
  // Its process takes a moment more to go.
  if (update.type === "ended") setTimeout(refreshList, 500);
  // Words are the user's, whichever attempt gives them back.
  if (update.type === "back") {
    const { messages, why } = update;
    const key = keyOfAttempt(attempt);
    if (messages.length) giveBack(key, messages);
    if (why !== null) {
      addSystemMessage(whence(key) + why);
      if (messages.length && !(boxShows(key) && assistant.phase === "ready")) whys.set(key, [...whys.get(key) ?? [], why]);
    }
    return;
  }
  if (attempt === left) return heardLeft(update);
  if (!acceptsUpdate(assistant, attempt)) return;
  switch (update.type) {
    case "opening": {
      if (!transition({ attempt, type: "opening" })) break;
      // A new one has no key until now.
      const key = inHand ?? update.run;
      runs.set(attempt, key);
      hold(key);
      syncConfirmedChoice(update.opening);
      // A past transcript ends calm.
      if (!busy()) settleJob();
      whys.get(key)?.forEach(addSystemMessage);
      whys.delete(key);
      break;
    }
    case "model_changed":
      syncConfirmedChoice(update.opening);
      break;
    case "events":
      for (const event of update.events) {
        if (event.type === "rewound") rewound(event.turn, event.asked);
        else onDesktopEvent(event);
      }
      break;
    case "link":
      if (elsewhere) elsewhere.away = update.away;
      refreshBar();
      break;
    case "models":
      if (elsewhere) elsewhere.menu = update.menu;
      refreshControls();
      break;
    case "job_began":
      if (transition({ attempt, type: "job_began", job: update.job })) setStatus("Working…");
      break;
    case "queue":
      renderQueue(update.messages);
      break;
    case "job_done":
      if (transition({ attempt, type: "job_done", job: update.job })) {
        settleJob();
        if (update.stopped) addSystemMessage("Stopped.");
      }
      break;
    case "folders":
      sharedFolders = update.folders;
      renderFolders();
      break;
    case "folder_changed": {
      const { request, outcome } = update;
      if (request !== null) pending = settle(pending, request);
      renderFolders();
      // Another window's change is only told: its refusals and questions are its own.
      if (request !== null || (outcome.outcome !== "busy" && outcome.outcome !== "refused")) answered(outcome);
      break;
    }
    case "ended":
      if (elsewhere) {
        elsewhere.away = null;
        setTimeout(askPlace, 500, elsewhere.place);
      }
      if (!transition({ attempt, type: "ended" })) return;
      settleJob();
      renderQueue([]);
      if (!update.explained) addSystemMessage("This conversation was closed. Open it from the list to go on.");
      break;
    default: {
      /** @type {never} */
      const unhandled = update;
      return unhandled;
    }
  }
});

/** @param {FolderOutcome} outcome */
function answered(outcome) {
  switch (outcome.outcome) {
    case "added":
    case "withdrawn": {
      const said = notice(outcome, sharedFolders);
      if (said) addNotice(said);
      break;
    }
    case "refused":
      addSystemMessage(outcome.message);
      break;
    case "busy":
      // The preceding folder list contains it.
      confirmStopping(/** @type {SharedFolderDto} */ (sharedFolders.find((t) => t.id === outcome.folder)), outcome.message);
      break;
    case "ended":
      showEnding(outcome);
      break;
    default: {
      /** @type {never} */
      const unhandled = outcome;
      return unhandled;
    }
  }
}

/** The shell's message names the survivors and says that every one of them will be stopped.
 * @param {SharedFolderDto} folder @param {string} message */
async function confirmStopping(folder, message) {
  const attempt = assistant.attempt;
  const stop = await confirmDialog(message, {
    title: `Stop sharing “${folder.name}”?`,
    kind: "warning",
    okLabel: "Stop every command",
    cancelLabel: "Keep sharing",
  });
  if (stop && assistant.attempt === attempt && canCompose()) withdrawFolder(folder, "stop");
}

/** @param {SharedFolderDto} folder @param {import("./bindings/Survivors.ts").Survivors} survivors */
const withdrawFolder = (folder, survivors) =>
  request({ change: "withdraw", folder: folder.id, survivors }, folder.label);

/** @param {FolderChange} change @param {string} label */
async function request(change, label) {
  const attempt = assistant.attempt;
  const number = ++requests;
  pending = [...pending, { request: number, change, label }];
  renderFolders();
  try {
    await changeFolder(attempt, number, change);
  } catch (err) {
    if (assistant.attempt !== attempt) return;
    pending = settle(pending, number);
    renderFolders();
    addSystemMessage(String(err));
  }
}

/** @param {boolean} read_only */
async function addFolders(read_only) {
  const attempt = assistant.attempt;
  let picked;
  try {
    picked = await chooseFolders();
  } catch (err) {
    if (assistant.attempt === attempt) addSystemMessage(String(err));
    return;
  }
  if (assistant.attempt !== attempt || !canCompose()) return;
  if (!isDraft()) {
    for (const { path, label } of picked) {
      request({ change: "add", folder: { path, read_only } }, label);
    }
    return;
  }
  const fresh = picked.filter(({ path }) => !draft.some((d) => d.folder.path === path));
  redraft([...draft, ...fresh.map(({ path, label }) => ({ folder: { path, read_only }, label }))]);
}

/** @param {string} path */
const removeDrafted = (path) => redraft(draft.filter((d) => d.folder.path !== path));

/** @param {Drafted[]} folders */
function redraft(folders) {
  const moved = folders[0]?.folder.path !== draft[0]?.folder.path;
  draft = folders;
  refreshControls();
  renderFolders();
  if (moved) askRemembered();
}

/** @param {Extract<FolderOutcome, { outcome: "ended" }> | null} ending */
function showEnding(ending) {
  const banner = $("convo-ending");
  banner.hidden = ending === null;
  banner.textContent = ending?.message ?? "";
  banner.classList.toggle("unconfirmed", ending !== null && !ending.confirmed);
}

function renderFolders() {
  // Once the attempt ends, no change is in flight: those still pending will never be answered.
  const inFlight = assistant.phase === "ended" ? [] : pending;
  $("convo-chips").replaceChildren(...chips(sharedFolders, inFlight, draft).map(renderChip));
  $("add-folder").hidden = elsewhere !== null || !canCompose();
}

/** @param {Chip} chip */
function renderChip(chip) {
  const el = document.createElement("span");
  const locked = chip.kind === "shared" || chip.kind === "reachable" ? chip.folder.read_only
    : chip.kind === "chosen" ? confined(chip.folder)
    : chip.read_only;
  const name = document.createElement("span");
  name.className = "chip-name";
  if (locked) el.append(lockGlyph());
  el.append(name);
  if (chip.kind === "adding") {
    el.className = "chip pending";
    name.textContent = leaf(chip.label);
    el.title = chip.label + "\nBeing shared…";
    return el;
  }
  if (chip.kind === "chosen") {
    el.className = "chip";
    name.textContent = leaf(chip.label);
    el.title = chip.label + (locked ? "\nRead-only" : "");
    if (isDraft()) el.append(stopButton("Remove", name.textContent, () => removeDrafted(chip.folder.path)));
    return el;
  }
  const said = chipNote(chip, busy());
  const note = said === null ? [] : [span("chip-note", said)];
  if (chip.kind === "reachable") {
    el.className = "chip reachable";
    name.textContent = chip.folder.name;
    el.append(...note);
    el.title = chip.folder.label + (locked ? "\nRead-only" : "") + "\n" + chip.say;
    return el;
  }
  const { folder, leaving } = chip;
  el.className = "chip" + (leaving ? " pending" : "");
  name.textContent = folder.name;
  el.title = folder.label + (locked ? "\nRead-only" : "") + (leaving ? "\nStopping sharing…" : "");
  el.append(...note, stopButton("Stop sharing", folder.name, () => withdrawFolder(folder, "spare"), leaving || !canCompose()));
  return el;
}

/** @param {string} what @param {string} name @param {() => void} handler @param {boolean} [disabled] */
function stopButton(what, name, handler, disabled = false) {
  const stop = actionButton("×", "chip-stop", handler);
  stop.title = what;
  stop.setAttribute("aria-label", `${what} “${name}”`);
  stop.disabled = disabled;
  return stop;
}

const SVG = "http://www.w3.org/2000/svg";

function lockGlyph() {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("class", "lock");
  svg.setAttribute("viewBox", "0 0 12 12");
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", "read-only");
  const shackle = document.createElementNS(SVG, "path");
  shackle.setAttribute("d", "M3.8 5.5V4a2.2 2.2 0 0 1 4.4 0v1.5");
  const body = document.createElementNS(SVG, "rect");
  for (const [k, v] of Object.entries({ x: "2", y: "5.5", width: "8", height: "5.5", rx: "1.2" })) body.setAttribute(k, v);
  svg.append(shackle, body);
  return svg;
}

const addMenu = /** @type {HTMLDetailsElement} */ ($("add-folder"));
for (const [id, readOnly] of /** @type {const} */ ([["add-writable", false], ["add-read-only", true]])) {
  $(id).addEventListener("click", () => {
    addMenu.open = false;
    addFolders(readOnly);
  });
}
document.addEventListener("click", (e) => {
  if (addMenu.open && e.target instanceof Node && !addMenu.contains(e.target)) addMenu.open = false;
});

async function submit() {
  const field = /** @type {HTMLTextAreaElement} */ ($("message"));
  const text = field.value.trim();
  if (!text && !pictures.length || !canCompose() || whyUnsendable()) return;
  const picked = isDraft() ? draftChoice() : null;
  if (isDraft() && picked === null) {
    const { why, signIn } = noModel(getModelMenu());
    addSystemMessage(why);
    if (signIn) openAccounts();
    return;
  }
  const message = { text, pictures };
  field.value = "";
  pictures = [];
  refreshControls();
  const attempt = picked ? await startDraft(picked) : assistant.attempt;
  if (attempt === null) {
    giveBack("", [message]);
    return;
  }
  try {
    await sendMessage(attempt, message);
  } catch (err) {
    giveBack(keyOfAttempt(attempt), [message]);
    if (assistant.attempt === attempt) addSystemMessage(String(err));
  }
}

/** @param {string[]} prompts @param {string} typed */
const joined = (prompts, typed) => [...prompts, typed].filter((s) => s.trim()).join("\n\n");

/** Of one that never opened it is the draft's. @param {string} attempt */
const keyOfAttempt = (attempt) => runs.get(attempt) ?? "";

/** Whether the message box is the one of `key`. @param {string} key */
const boxShows = (key) => key === (inHand ?? "");

/** How a line about the box of `key` begins. @param {string} key */
const whence = (key) => boxShows(key) ? "" : "In the conversation before: ";

/** @param {string} key @param {(box: Required<UserMessage>) => Required<UserMessage>} change */
function changeBox(key, change) {
  if (!boxShows(key)) {
    boxes.set(key, change(boxes.get(key) ?? { text: "", pictures: [] }));
    return;
  }
  const field = /** @type {HTMLTextAreaElement} */ ($("message"));
  ({ text: field.value, pictures } = change({ text: field.value, pictures }));
  refreshControls();
}

/** Puts messages back in the box of `key`, before what is there. @param {string} key @param {UserMessage[]} messages */
function giveBack(key, messages) {
  changeBox(key, (box) => ({
    text: joined(messages.map((m) => m.text), box.text),
    pictures: [...messages.flatMap((m) => m.pictures ?? []), ...box.pictures],
  }));
  if (boxShows(key)) $("message").focus();
  else addNotice("A message is back in the box that it was written in.");
}

/** One file at a time, since a large one takes much memory, and in the order pasted. */
let fits = Promise.resolve();

/** Adds the picture in a pasted file to the box that is in hand now. @param {File} file */
function fit(file) {
  const { attempt } = assistant;
  fitting.push(attempt);
  refreshControls();
  fits = fits.then(() => fitPicture(file)).then(
    (picture) => changeBox(keyOfAttempt(attempt), (box) => ({ ...box, pictures: [...box.pictures, picture] })),
    (err) => addSystemMessage(whence(keyOfAttempt(attempt)) + err),
  ).then(() => {
    fitting.shift();
    refreshControls();
  });
}

function stop() {
  if (assistant.phase !== "accepted" && assistant.phase !== "ready") return;
  const { attempt, job } = assistant;
  if (job !== null) heed(attempt, stopJob(attempt, job));
}

function recall() {
  const attempt = assistant.attempt;
  heed(attempt, recallQueued(attempt));
}

/** @param {string[]} messages */
function renderQueue(messages) {
  queued = messages;
  refreshRewind();
  const strip = $("queued");
  strip.replaceChildren();
  strip.hidden = messages.length === 0;
  for (const message of messages) {
    const text = document.createElement("div");
    text.textContent = message;
    strip.append(text);
  }
  if (messages.length) {
    const edit = document.createElement("button");
    edit.type = "button";
    edit.className = "btn-quiet";
    edit.textContent = "Edit";
    edit.addEventListener("click", recall);
    strip.append(edit);
  }
}

/** Whether the key is the input method's: 229 where it ends the composition. @param {KeyboardEvent} e */
const composing = (e) => e.isComposing || e.keyCode === 229;

$("stop").addEventListener("click", stop);
$("send").addEventListener("click", submit);
document.addEventListener("keydown", (e) => {
  if (composing(e)) return;
  // Under a dialog, Esc is the dialog's.
  const { open } = /** @type {HTMLDialogElement} */ ($("accounts"));
  if (e.key !== "Escape" || open || !screens.conversation.classList.contains("active")) return;
  if (addMenu.open) {
    e.preventDefault();
    addMenu.open = false;
  } else if (busy()) {
    e.preventDefault();
    stop();
  }
});
$("message").addEventListener("paste", (e) => {
  const words = e.clipboardData?.getData("text/plain") ?? "";
  const files = [...e.clipboardData?.files ?? []];
  // Words go first, for some programs add a picture of them.
  if (words.trim() || (words && !files.length)) return;
  e.preventDefault();
  files.forEach(fit);
  if (!files.length) addSystemMessage("The clipboard holds no picture that this window can read.");
});
$("message").addEventListener("keydown", (e) => {
  if (composing(e)) return;
  if (e.key === "ArrowUp" && !/** @type {HTMLTextAreaElement} */ ($("message")).value && !pictures.length && !whyUnsendable() && queued.length) {
    e.preventDefault();
    recall();
  } else if (e.key === "Enter" && !e.shiftKey) {
    e.preventDefault();
    submit();
  }
});
