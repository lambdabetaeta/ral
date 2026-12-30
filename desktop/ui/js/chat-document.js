import { renderMarkCard } from "./card-renderer.js";
import { highlightRal } from "./ral-highlight.js";

// Blocks are transcript data; only the projector reconciles them with the DOM.
export let blocks = [];

let changed = () => {};

/** @param {() => void} fn */
export function onChange(fn) {
  changed = fn;
}

// Prose and dial streams are mutually exclusive; closing leaves a dial in the document.
/** The answer that is being written; one that has ended is `open` no more.
 * @type {{ kind: "assistant", text: string, open: boolean, rev: number } | null} */
export let streamingProse = null;
let openDial = null;
// The shell's `open` events count into this copy: only they and answers change it.
let unfinished = "";

// True while the trunk awaits the model and nothing of that step has arrived.
export let thinking = false;

/** @param {boolean} value */
export function setThinking(value) {
  if (thinking === value) return;
  thinking = value;
  changed();
}

/** What is being waited for before the assistant has a state.
 * @type {string | null} */
export let preparing = null;

/** @param {string | null} what */
export function setPreparing(what) {
  if (preparing === what) return;
  preparing = what;
  changed();
}

export function resetDocument() {
  blocks = [];
  streamingProse = null;
  openDial = null;
  unfinished = "";
  thinking = false;
  preparing = null;
  changed();
}

export function clearOpenDial() {
  openDial = null;
}

function prose() {
  if (streamingProse) return streamingProse;
  openDial = null;
  return streamingProse = pushBlock({ kind: "assistant", text: "", open: true });
}

/** The prose of an answer that has ended, never blank. @param {string} text */
export function addAnswer(text) {
  unfinished = "";
  const block = prose();
  block.text = text;
  block.open = false;
  streamingProse = null;
  bump(block);
}

/** The unfinished text: its first `keep` UTF-16 units stand, then `text`.
 * @param {number} keep @param {string} text */
export function setUnfinished(keep, text) {
  unfinished = unfinished.slice(0, keep) + text;
  // Whitespace alone opens no bubble and splits no dial.
  if (!unfinished.trim()) return dropUnfinished();
  const block = prose();
  block.text = unfinished;
  bump(block);
}

export function dropUnfinished() {
  if (!streamingProse) return;
  blocks.splice(blocks.indexOf(streamingProse), 1);
  streamingProse = null;
  changed();
}

// Every mutation bumps rev and requests projection; unchanged revisions retain their elements.
function pushBlock(block) {
  block.rev = 0;
  blocks.push(block);
  changed();
  return block;
}

export function bump(block) {
  block.rev += 1;
  changed();
}

/** @param {string} text @param {number | null} turn the turn it opened; steering opens none
 * @param {import("./pictures.js").Picture[]} pictures */
export function addUserMessage(text, turn, pictures) {
  pushBlock({ kind: "user", text, turn, pictures });
}

/** Cuts the document where `/rewind turn` cuts the context: at the first prompt opening
 * that turn or a later one. The prompt that opened `turn` is returned, or null.
 * @param {number} turn @returns {import("./pictures.js").UserMessage | null} */
export function rewindTo(turn) {
  const at = blocks.findIndex((b) => b.kind === "user" && b.turn !== null && b.turn >= turn);
  if (at < 0) return null;
  const [cut] = blocks.splice(at);
  if (!blocks.includes(streamingProse)) streamingProse = null;
  if (!blocks.includes(openDial)) openDial = null;
  changed();
  return cut.turn === turn ? cut : null;
}

export function addSystemMessage(text) {
  pushBlock({ kind: "system", text });
}

/** Something the user did, recorded where it fell in the conversation; not an error.
 * One that asks has an `act`, whose button goes once it is clicked.
 * @param {string} text @param {{ label: string, run: () => void } | null} [act] */
export function addNotice(text, act = null) {
  pushBlock({ kind: "notice", text, act });
}

// Surfaced cards close both streams, preserving temporal order.
export function addCardBlock(marks) {
  if (!marks.length) return; // an empty card would render as bare chrome
  dropUnfinished();
  openDial = null;
  pushBlock({ kind: "card", marks, rung: 1 });
}

/** A file that the assistant gave; it stands outside the steps, as a card does.
 * @param {string} run @param {string} name */
export function addFileBlock(run, name) {
  dropUnfinished();
  openDial = null;
  pushBlock({ kind: "file", run, name });
}

const RUNG_LABELS = ["", "all steps", "all scripts"];

// A new dial enters with its first entry, never as an empty shell; opening ends prose.
function ensureDial() {
  if (openDial) return openDial;
  dropUnfinished();
  openDial = { kind: "dial", entries: [], notes: [], rung: 0, helpers: 0, rev: 0 };
  blocks.push(openDial);
  return openDial;
}

export function rotateRung(block) {
  block.rung = (block.rung + 1) % 3;
  bump(block);
}

// The tip names the latest step, or with no step the latest event that the body may hide.
function dialHeaderText({ entries }) {
  const latest = entries.findLast((e) => e.intent) ?? entries.findLast((e) => e.text && !e.urgent);
  return latest?.intent ?? latest?.text ?? "";
}

export function renderDialBlock(block) {
  const el = document.createElement("div");
  el.className = "dial";
  el.dataset.rung = String(block.rung);

  const head = document.createElement("button");
  head.type = "button";
  head.className = "dial-head";
  head.setAttribute("aria-expanded", String(block.rung > 0));
  head.addEventListener("click", () => rotateRung(block));

  const mark = document.createElement("span");
  mark.className = "dial-mark";
  mark.setAttribute("aria-hidden", "true");
  const tip = document.createElement("span");
  tip.className = "dial-tip";
  tip.textContent = dialHeaderText(block);
  const rungLabel = document.createElement("span");
  rungLabel.className = "dial-rung";
  rungLabel.textContent = RUNG_LABELS[block.rung];
  head.append(mark, tip, rungLabel);

  if (block.helpers) {
    const helpers = document.createElement("span");
    helpers.className = "dial-helpers";
    helpers.textContent = block.helpers + (block.helpers === 1 ? " helper" : " helpers");
    head.appendChild(helpers);
  }

  const body = document.createElement("div");
  body.className = "dial-body";
  for (const entry of block.entries) {
    const item = renderDialEntry(entry, block.rung);
    if (item) body.appendChild(item);
  }
  if (block.rung === 2 && block.notes.length) {
    body.appendChild(renderDialNotes(block.notes));
  }

  el.append(head, body);
  el.classList.toggle("empty-body", body.childElementCount === 0);
  return el;
}

// Calls and event heads start at rung 1, scripts, process cards and what is beneath an event at
// rung 2; an urgent event is whole at every rung.
function renderDialEntry(entry, rung) {
  if (entry.kind === "event") return renderEvent(entry, rung);
  const children = [
    rung >= 1 && entry.intent ? entryHeading(entry) : null,
    rung >= 2 ? entryScript(entry) : null,
    ...(rung >= 2 ? entry.cards.map((marks) => renderMarkCard(marks)) : []),
  ].filter(Boolean);
  if (!children.length) return null;
  const item = document.createElement("div");
  item.className = "dial-entry";
  item.append(...children);
  return item;
}

function renderEvent({ marks, hint, urgent }, rung) {
  if (rung === 0 && !urgent) return null;
  const whole = rung === 2 || urgent;
  const item = document.createElement("div");
  item.className = "dial-entry dial-event";
  item.append(renderMarkCard(whole ? marks : marks.slice(0, 1)));
  if (whole && hint) item.append(noteLine("↳ " + hint));
  return item;
}

function entryHeading(entry) {
  const heading = document.createElement("div");
  heading.className = "dial-entry-head";
  heading.textContent = entry.intent;
  return heading;
}

function entryScript(entry) {
  if (!entry.script) return null;
  const pre = document.createElement("pre");
  pre.className = "dial-script";
  pre.textContent = entry.script;
  highlightRal(pre);
  return pre;
}

function renderDialNotes(notes) {
  const box = document.createElement("div");
  box.className = "dial-notes";
  box.append(...notes.map(noteLine));
  return box;
}

function noteLine(text) {
  const line = document.createElement("div");
  line.className = "dial-note";
  line.textContent = text;
  return line;
}

export function dialAddCall(p) {
  const dial = ensureDial();
  dial.entries.push({ kind: "call", intent: p.summary || p.tool, script: p.cmd, cards: [] });
  bump(dial);
}

/** The glyph leads the head, in the verb's ink, so that only a fault is red.
 * @param {Extract<import("./bindings/DesktopEvent.ts").DesktopEvent, { type: "event" }>} p */
export function dialAddEvent({ sign, marks: [first, ...beneath], hint, urgent }) {
  const { spans } = /** @type {Extract<typeof first, { mark: "text" }>} */ (first);
  const head = [{ role: spans[0].role, text: sign + " " }, ...spans];
  const dial = ensureDial();
  dial.entries.push({
    kind: "event",
    text: head.map((s) => s.text).join(""),
    marks: [{ mark: "text", spans: head }, ...beneath],
    hint,
    urgent,
  });
  bump(dial);
}

// Process cards fold into the dial at the deepest rung.
export function dialAddProcessCard(marks) {
  if (!marks.length) return;
  const dial = ensureDial();
  const last = dial.entries[dial.entries.length - 1];
  if (last && last.cards) last.cards.push(marks);
  else dial.entries.push({ kind: "card", intent: null, cards: [marks] });
  bump(dial);
}

// Busy helpers are counted in one dial, though others have opened since.
export function dialAddHelpers(busy) {
  const dial = blocks.findLast((b) => b.helpers) ?? (busy ? ensureDial() : null);
  if (!dial) return;
  dial.helpers = busy;
  bump(dial);
}

// Telemetry cannot open a dial.
export function dialAddNote(text) {
  if (!openDial) return;
  openDial.notes.push(text);
  bump(openDial);
}
