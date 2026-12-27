import { $, show, screens, actionButton } from "./dom.js";
import { acceptsUpdate, advance } from "./attempt.js";
import { confirmDialog, transcriptEl } from "./core.js";
import {
  startConversation,
  switchModel,
  endConversation,
  sendMessage,
  stopJob,
  recallQueued,
  rewind,
  changeFolder,
  chooseFolders,
  openUrl,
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
import { chips, kept, notice, settle } from "./folders.js";
import { holdsReadOnly, product, readOnly, runtimeNames } from "./product.js";
import { getModelMenu, onModelMenu, rememberedOr } from "./model-menu.js";
import { onPick, renderPickers, resolve } from "./pickers.js";
import { showSplash } from "./splash.js";
import { noModel } from "./welcome.js";
import { openAccounts } from "./accounts.js";

/** @typedef {import("./bindings/ChosenFolder.ts").ChosenFolder} ChosenFolder */
/** @typedef {import("./bindings/Choice.ts").Choice} Choice */
/** @typedef {import("./bindings/Opening.ts").Opening} Opening */
/** @typedef {import("./bindings/StartOptions.ts").StartOptions} StartOptions */
/** @typedef {import("./bindings/TenureDto.ts").TenureDto} TenureDto */
/** @typedef {import("./bindings/FolderChange.ts").FolderChange} FolderChange */
/** @typedef {import("./bindings/FolderOutcome.ts").FolderOutcome} FolderOutcome */
/** @typedef {import("./folders.js").Pending} Pending */
/** @typedef {import("./folders.js").Chip} Chip */
/** @typedef {import("./folders.js").Drafted} Drafted */
/** @typedef {import("./pickers.js").Mode} Mode */

/** The folders the draft shares, as chosen; its session starts with them, and Start again shares them until the shell lists tenures. */
/** @type {Drafted[]} */
let draft = [];
/** What the pickers stand on: the draft's own choice, then the model in force. */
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
/** @type {TenureDto[]} */
let tenures = [];
/** Changes sent and not answered; kept once the attempt ends, for Start again. */
/** @type {Pending[]} */
let pending = [];
// Never reused, so an outcome can only answer the request that carried its number.
let requests = 0;
/** The attempt Start again ended: heard until it ends, so a failure in its teardown is still told. */
/** @type {string | null} */
let ending = null;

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
  return isDraft() || assistant.phase === "accepted" || assistant.phase === "ready";
}

function busy() {
  return (assistant.phase === "accepted" || assistant.phase === "ready") && assistant.job !== null;
}

/** What a draft would start with. */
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

/** Opens a draft carrying `folders` and `picked`; the session starts at its first Send.
 * @param {StartOptions} options @param {Drafted[]} folders @param {Choice | null} picked */
export function enterDraft(options, folders, picked) {
  startOptions = options;
  draft = folders;
  choice = picked;
  $("add-writable").hidden = readOnly(options);
  $("add-read-only").hidden = !holdsReadOnly(options);
  become(DRAFT);
  show("conversation");
  askRemembered();
}

/** Leaves the conversation for a draft; what its ending reports afterwards stays shown. */
function clearConversation() {
  tenures = [];
  pending = [];
  choseModel = false;
  setStatus("");
  showEnding(null);
  resetDocument();
  renderQueue([]);
  become(DRAFT);
}

/** Starts the session the draft describes; its attempt once accepted, null if the start failed (the
 * reason said) or the attempt was superseded meanwhile.
 * @param {Choice} picked @returns {Promise<string | null>} */
async function startDraft(picked) {
  const attempt = crypto.randomUUID();
  choice = picked;
  become({ attempt, phase: "starting" });
  setPreparing(startOptions.runtime === "vm" ? "Starting the machine…" : "Starting the assistant…");
  try {
    await startConversation(draft.map(({ folder }) => ({ ...folder, read_only: confined(folder) })), picked, startOptions, attempt);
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
  field.disabled = !canCompose();
  field.placeholder = busy() ? "Queue a follow-up…" : "What would you like done?";
  /** @type {HTMLButtonElement} */ ($("send")).disabled = !canCompose();
  $("stop").hidden = !busy();
  refreshRewind();
  renderPickers(getModelMenu(), choice, pickerMode());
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

/** What comes of a command is news; only its failure is told here.
 * @param {string} attempt @param {Promise<void>} sent */
async function heed(attempt, sent) {
  try {
    await sent;
  } catch (err) {
    if (assistant.attempt === attempt) addSystemMessage(String(err));
  }
}

onRewind(requestRewind);

/** The shell made the rewind: the transcript is cut, and the prompt returns for editing.
 * @param {number} turn */
function rewound(turn) {
  const prompt = rewindTo(turn);
  if (prompt !== null) restoreToComposer([prompt]);
}

/** @returns {Mode} */
function pickerMode() {
  if (isDraft()) return "draft";
  // An opening is known exactly when the attempt is ready.
  return assistant.phase === "ready" && product.capabilities.mid_session_model_switch ? "switch" : "locked";
}

/** A draft shows the welcome and, with a splash behind it, the way back; a session, how to start again.
 * A fall back to the host is always named, with its reason; a runtime the user chose is not repeated. */
function refreshBar() {
  const drafting = isDraft();
  const returns = drafting && product.capabilities.runtime_choice;
  const fellBack = product.vm_unavailable !== null;
  const label = describeRuntime(startOptions);
  $("welcome").hidden = !drafting;
  $("start-again").hidden = drafting;
  const tag = $("runtime-tag");
  tag.hidden = returns || !fellBack;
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
function heardEnding(update) {
  if (update.type === "ended") ending = null;
  else if (update.type === "events") {
    for (const event of update.events) {
      if (event.type === "failure") addSystemMessage(`While the previous conversation ended: ${event.message}`);
    }
  }
}

onConversationEvent(({ attempt, update }) => {
  // Words are the user's, whichever attempt gives them back.
  if (update.type === "back") {
    restoreToComposer(update.texts);
    if (update.why !== null) addSystemMessage(update.why);
    return;
  }
  if (attempt === ending) return heardEnding(update);
  if (!acceptsUpdate(assistant, attempt)) return;
  switch (update.type) {
    case "opening":
      if (transition({ attempt, type: "opening" })) syncConfirmedChoice(update.opening);
      break;
    case "model_changed":
      syncConfirmedChoice(update.opening);
      break;
    case "events":
      for (const event of update.events) {
        if (event.type === "rewound") rewound(event.turn);
        else onDesktopEvent(event);
      }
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
      tenures = update.tenures;
      renderFolders();
      break;
    case "folder_changed":
      if (update.request !== null) pending = settle(pending, update.request, update.outcome.outcome);
      renderFolders();
      answered(update.outcome);
      break;
    case "ended":
      if (!transition({ attempt, type: "ended" })) return;
      settleJob();
      renderQueue([]);
      if (!update.explained) addSystemMessage("The assistant stopped unexpectedly. Choose Start again to continue.");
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
      const said = notice(outcome, tenures);
      if (said) addNotice(said);
      break;
    }
    case "refused":
      addSystemMessage(outcome.message);
      break;
    case "busy":
      // The tenures published just before name it.
      confirmStopping(/** @type {TenureDto} */ (tenures.find((t) => t.id === outcome.tenure)), outcome.message);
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
 * @param {TenureDto} tenure @param {string} message */
async function confirmStopping(tenure, message) {
  const attempt = assistant.attempt;
  const stop = await confirmDialog(message, {
    title: `Stop sharing “${tenure.name}”?`,
    kind: "warning",
    okLabel: "Stop every command",
    cancelLabel: "Keep sharing",
  });
  if (stop && assistant.attempt === attempt && canCompose()) withdrawFolder(tenure, "stop");
}

/** @param {TenureDto} tenure @param {import("./bindings/Survivors.ts").Survivors} survivors */
const withdrawFolder = (tenure, survivors) =>
  request({ change: "withdraw", tenure: tenure.id, survivors }, tenure.label);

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
    pending = settle(pending, number, "refused");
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
  $("convo-chips").replaceChildren(...chips(tenures, inFlight, draft).map(renderChip));
  $("add-folder").hidden = !canCompose();
}

const leaf = (label) => label.replace(/\/+$/, "").split("/").pop() || label;

/** @param {Chip} chip */
function renderChip(chip) {
  const el = document.createElement("span");
  const locked = chip.kind === "shared" || chip.kind === "reachable" ? chip.tenure.read_only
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
  if (chip.kind === "reachable") {
    const note = document.createElement("span");
    note.className = "chip-note";
    note.textContent = "still reachable";
    el.className = "chip reachable";
    name.textContent = chip.tenure.name;
    el.append(note);
    el.title = chip.tenure.label + (locked ? "\nRead-only" : "") + "\n" + chip.say;
    return el;
  }
  const { tenure, leaving } = chip;
  el.className = "chip" + (leaving ? " pending" : "");
  name.textContent = tenure.name;
  el.title = tenure.label + (locked ? "\nRead-only" : "") + (leaving ? "\nStopping sharing…" : "");
  el.append(stopButton("Stop sharing", tenure.name, () => withdrawFolder(tenure, "spare"), leaving || !canCompose()));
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
  if (!text || !canCompose()) return;
  const picked = isDraft() ? draftChoice() : null;
  if (isDraft() && picked === null) {
    const { why, signIn } = noModel(getModelMenu());
    addSystemMessage(why);
    if (signIn) openAccounts();
    return;
  }
  field.value = "";
  const attempt = picked ? await startDraft(picked) : assistant.attempt;
  if (attempt === null) {
    restoreToComposer([text]);
    return;
  }
  try {
    await sendMessage(attempt, text);
  } catch (err) {
    restoreToComposer([text]);
    if (assistant.attempt === attempt) addSystemMessage(String(err));
  }
}

/** @param {string[]} prompts */
function restoreToComposer(prompts) {
  const field = /** @type {HTMLTextAreaElement} */ ($("message"));
  field.value = [...prompts, field.value].filter(s => s.trim()).join("\n\n");
  field.focus();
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

$("stop").addEventListener("click", stop);
$("send").addEventListener("click", submit);
document.addEventListener("keydown", (e) => {
  // Under a dialog, Esc is the dialog's.
  if (e.key !== "Escape" || !screens.conversation.classList.contains("active") || document.querySelector("dialog[open]")) {
    return;
  }
  if (addMenu.open) {
    e.preventDefault();
    addMenu.open = false;
  } else if (busy()) {
    e.preventDefault();
    stop();
  }
});
$("message").addEventListener("keydown", (e) => {
  if (e.key === "ArrowUp" && !/** @type {HTMLTextAreaElement} */ ($("message")).value && queued.length) {
    e.preventDefault();
    recall();
  } else if (e.key === "Enter" && !e.shiftKey) {
    e.preventDefault();
    submit();
  }
});

$("start-again").addEventListener("click", async () => {
  const button = /** @type {HTMLButtonElement} */ ($("start-again"));
  if (button.disabled) return;
  button.disabled = true;
  try {
    if (!await confirmDialog("This begins a fresh conversation. Everything already " +
      "changed in your folders stays exactly as it is.", { title: "Start again?", kind: "warning" })) return;
    // Before resetting: a withdrawal still pending must not be shared again.
    const folders = tenures.length === 0 ? draft : kept(tenures, pending);
    const ended = assistant.attempt;
    ending = ended;
    clearConversation();
    if (product.capabilities.runtime_choice) showSplash(folders, choice);
    else enterDraft(startOptions, folders, choice);
    await endConversation(ended);
  } catch (err) {
    addSystemMessage(String(err));
  } finally {
    button.disabled = false;
  }
});
