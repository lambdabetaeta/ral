import { $, show, screens, actionButton } from "./dom.js";
import { acceptsUpdate, advance } from "./attempt.js";
import { withdrawals } from "./withdrawals.js";
import { confirmDialog } from "./core.js";
import {
  startConversation,
  switchModel,
  sendMessage,
  stopJob,
  recallQueued,
  changeFolder,
  chooseFolders,
  openUrl,
  onConversationEvent,
} from "./ipc.js";
import { setFacts, setFactSwitchEnabled, setModelSwitchHandler, setStatus } from "./status.js";
import {
  addSystemMessage,
  addNotice,
  resetDocument,
  clearOpenDial,
  closeStreamingProse,
  setThinking,
} from "./chat-document.js";
import { showFolders, resetReport } from "./change-report.js";
import { onDesktopEvent } from "./projector.js";
import { chips, kept, notice, settle } from "./folders.js";
import { getBootstrap, isProfileReadOnly, resolveStartOptions } from "./product.js";

/** @typedef {import("./bindings/ChosenFolder.ts").ChosenFolder} ChosenFolder */
/** @typedef {import("./bindings/Choice.ts").Choice} Choice */
/** @typedef {import("./bindings/Opening.ts").Opening} Opening */
/** @typedef {import("./bindings/StartOptions.ts").StartOptions} StartOptions */
/** @typedef {import("./bindings/TenureDto.ts").TenureDto} TenureDto */
/** @typedef {import("./bindings/FolderChange.ts").FolderChange} FolderChange */
/** @typedef {import("./bindings/FolderOutcome.ts").FolderOutcome} FolderOutcome */
/** @typedef {import("./folders.js").Pending} Pending */
/** @typedef {import("./folders.js").Chip} Chip */

/** The folders this conversation began with; Start again shares them until the shell lists tenures. */
/** @type {ChosenFolder[]} */
let chosen = [];
/** @type {Choice | null} */
let choice = null;
/** @type {StartOptions | null} */
let startOptions = null;
/** @type {Opening | null} */
let currentOpening = null;
/** @type {TenureDto[]} */
let tenures = [];
/** Changes sent and not answered; kept once the attempt ends, for Start again. */
/** @type {Pending[]} */
let pending = [];
// Never reused, so an outcome can only answer the request that carried its number.
let requests = 0;

/** @param {ChosenFolder[]} folders */
function resetTranscript(folders) {
  chosen = folders;
  tenures = [];
  pending = [];
  currentOpening = null;
  setFacts(null);
  // A restart must not inherit the superseded conversation's outstanding state.
  setStatus("");
  showEnding(null);
  resetDocument();
  resetReport();
  renderQueue([]);
  show("conversation");
}

/** @param {ChosenFolder[]} folders @param {Choice} picked @param {StartOptions | null} [options] */
export function enterConversation(folders, picked, options = null) {
  const boot = getBootstrap();
  const resolved = options ?? resolveStartOptions(boot, boot.default_runtime, boot.default_profile);
  choice = picked;
  startOptions = resolved;
  resetTranscript(folders);
  return startAssistant(folders, picked, resolved);
}

/** @typedef {import("./attempt.js").Attempt} Attempt */
/** @typedef {import("./attempt.js").Action} Action */
/** @type {Attempt} */
let assistant = { attempt: "", phase: "ended" };
/** @type {string[]} */
let queued = [];
let withdraw = withdrawalQueue(assistant.attempt);

/** @param {string} attempt */
function withdrawalQueue(attempt) {
  return withdrawals(
    () => assistant.attempt === attempt,
    restoreToComposer,
    (error) => addSystemMessage(String(error)),
  );
}

/** @param {Action} action */
function transition(action) {
  const next = advance(assistant, action);
  if (!next) return false;
  assistant = next;
  refreshComposer();
  renderFolders();
  return true;
}

function canCompose() {
  return assistant.phase === "accepted" || assistant.phase === "ready";
}

function busy() {
  return (assistant.phase === "accepted" || assistant.phase === "ready") && assistant.job !== null;
}

/** @param {ChosenFolder[]} folders @param {Choice} picked @param {StartOptions} options */
async function startAssistant(folders, picked, options) {
  const attempt = crypto.randomUUID();
  assistant = { attempt, phase: "starting" };
  withdraw = withdrawalQueue(attempt);
  refreshComposer();
  renderFolders();
  try {
    await startConversation(folders, picked, options, attempt);
    // Accepted messages queue until boot; acceptance is not readiness.
    transition({ attempt, type: "accepted" });
  } catch (err) {
    if (transition({ attempt, type: "ended" })) {
      settleJob();
      addSystemMessage(String(err));
    }
  }
}

function settleJob() {
  closeStreamingProse();
  clearOpenDial();
  setThinking(false);
  setStatus("");
}

// Composer enablement must not overwrite the shell's current status narration.
function refreshComposer() {
  const field = /** @type {HTMLTextAreaElement} */ ($("message"));
  field.disabled = !canCompose();
  field.placeholder = busy() ? "Queue a follow-up…" : "What would you like done?";
  /** @type {HTMLButtonElement} */ ($("send")).disabled = !canCompose();
  $("stop").hidden = !busy();
  setFactSwitchEnabled(canCompose());
}

setModelSwitchHandler(async (nextChoice) => {
  if (!canCompose()) {
    setFacts(currentOpening, choice);
    return;
  }
  const attempt = assistant.attempt;
  try {
    await switchModel(attempt, nextChoice);
  } catch (err) {
    if (assistant.attempt === attempt) {
      setFacts(currentOpening, choice);
      addSystemMessage(String(err));
    }
  }
});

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
function syncConfirmedChoice(opening) {
  currentOpening = opening;
  choice = { account: opening.account, model: opening.model, effort: opening.effort };
  setFacts(opening, choice);
}

onConversationEvent(({ attempt, update }) => {
  if (!acceptsUpdate(assistant, attempt)) return;
  switch (update.type) {
    case "opening":
      if (transition({ attempt, type: "opening" })) syncConfirmedChoice(update.opening);
      break;
    case "model_changed":
      syncConfirmedChoice(update.opening);
      break;
    case "event":
      onDesktopEvent(update.event);
      if (update.event.type === "error") setFacts(currentOpening, choice);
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
      showFolders(tenures);
      renderFolders();
      break;
    case "folder_changed":
      if (update.request !== null) pending = settle(pending, update.request);
      renderFolders();
      answered(update.outcome);
      break;
    case "ended":
      if (!transition({ attempt, type: "ended" })) return;
      settleJob();
      restoreToComposer(queued);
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
    pending = settle(pending, number);
    renderFolders();
    addSystemMessage(String(err));
  }
}

/** The folders picked, honoring the active profile lock; none when cancelled or the picker fails.
 * @returns {Promise<ChosenFolder[]>} */
async function pickFolders() {
  const readOnly = isProfileReadOnly(startOptions);
  try {
    return (await chooseFolders()).map(({ path }) => ({ path, read_only: readOnly }));
  } catch (err) {
    addSystemMessage(String(err));
    return [];
  }
}

/** @param {boolean} read_only */
async function addFolders(read_only) {
  const effectiveReadOnly = read_only || isProfileReadOnly(startOptions);
  const attempt = assistant.attempt;
  let picked;
  try {
    picked = await chooseFolders();
  } catch (err) {
    if (assistant.attempt === attempt) addSystemMessage(String(err));
    return;
  }
  if (assistant.attempt !== attempt || !canCompose()) return;
  for (const { path, label } of picked) {
    request({ change: "add", folder: { path, read_only: effectiveReadOnly } }, label);
  }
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
  $("convo-chips").replaceChildren(...chips(tenures, inFlight).map(renderChip));
  $("add-folder").hidden = !canCompose();
  $("add-writable").hidden = isProfileReadOnly(startOptions);
}

const leaf = (label) => label.replace(/\/+$/, "").split("/").pop() || label;

/** @param {Chip} chip */
function renderChip(chip) {
  const el = document.createElement("span");
  const readOnly = chip.kind === "shared" ? chip.tenure.read_only : chip.read_only;
  const name = document.createElement("span");
  name.className = "chip-name";
  if (readOnly) el.append(lockGlyph());
  el.append(name);
  if (chip.kind === "adding") {
    el.className = "chip pending";
    name.textContent = leaf(chip.label);
    el.title = chip.label + "\nBeing shared…";
    return el;
  }
  const { tenure, leaving } = chip;
  el.className = "chip" + (leaving ? " pending" : "");
  name.textContent = tenure.name;
  el.title = tenure.label + (readOnly ? "\nRead-only" : "") + (leaving ? "\nStopping sharing…" : "");
  const stop = actionButton("×", "chip-stop", () => withdrawFolder(tenure, "spare"));
  stop.title = "Stop sharing";
  stop.setAttribute("aria-label", `Stop sharing “${tenure.name}”`);
  stop.disabled = leaving || !canCompose();
  el.append(stop);
  return el;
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
  const attempt = assistant.attempt;
  if (!text || !canCompose()) return;
  field.value = "";
  try {
    await sendMessage(attempt, text);
  } catch (err) {
    if (assistant.attempt !== attempt) return;
    restoreToComposer([text]);
    addSystemMessage(String(err));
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
  if (job === null) return;
  return withdraw(() => stopJob(attempt, job));
}

function recall() {
  const attempt = assistant.attempt;
  return withdraw(() => recallQueued(attempt));
}

/** @param {string[]} messages */
function renderQueue(messages) {
  queued = messages;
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
  if (e.key !== "Escape" || !screens.conversation.classList.contains("active")) return;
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
    if (choice === null) {
      show("start");
      return;
    }
    // Before resetting: a withdrawal still pending must not be shared again.
    const folders = tenures.length === 0 ? chosen : kept(tenures, pending);
    // With no folder left, choose afresh; the new conversation supersedes this one, and a cancel keeps it.
    const next = folders.length > 0 ? folders : await pickFolders();
    if (next.length > 0) await enterConversation(next, choice, startOptions);
  } finally {
    button.disabled = false;
  }
});
