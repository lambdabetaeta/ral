import { growProse } from "./prose.js";
import {
  blocks,
  onChange,
  streamingProse,
  renderDialBlock,
  clearOpenDial,
  addToken,
  setUnfinished,
  endStep,
  addSystemMessage,
  addUserMessage,
  closeStreamingProse,
  dialAddNote,
  dialAddReadout,
  dialAddCall,
  dialAddHarness,
  addCardBlock,
  rotateRung,
  thinking,
  setThinking,
  preparing,
  setPreparing,
  dialAddProcessCard,
  dialAddHelpers,
  dialAddHelperDone,
} from "./chat-document.js";
import { renderMarkCard } from "./card-renderer.js";
import { waitingEl, setWaitingLine, startArmillary, stopArmillary } from "./armillary.js";
import { transcriptEl, pinTranscript } from "./core.js";
import { setStatus } from "./status.js";
import { actionButton } from "./dom.js";

/** @type {(turn: number) => void} */
let requestRewind = () => {};

/** @param {(turn: number) => void} fn */
export function onRewind(fn) {
  requestRewind = fn;
}

// Unchanged revisions retain their nodes and animations; replacements are marked settled.
const memo = new WeakMap();

function projectBlock(block) {
  const known = memo.get(block);
  if (known && known.rev === block.rev) return known.el;
  // Update prose in place; settled markdown and typeset math must not be rebuilt.
  if (block.kind === "assistant" && known) {
    growProse(/** @type {HTMLElement} */ (known.el.firstElementChild), block);
    memo.set(block, { el: known.el, rev: block.rev });
    return known.el;
  }
  const el = renderBlock(block);
  // renderBlock is exhaustive; TypeScript cannot infer that without its default arm.
  if (known) /** @type {HTMLElement} */ (el).classList.add("settled");
  memo.set(block, { el, rev: block.rev });
  return el;
}

// Reconcile without detaching surviving nodes, which would restart animations; coalesce on rAF.
let renderScheduled = false;
export function render() {
  if (renderScheduled) return;
  renderScheduled = true;
  requestAnimationFrame(renderNow);
}

onChange(render);

let armillaryShown = false;

function renderNow() {
  renderScheduled = false;
  const desired = blocks.map(projectBlock);
  const showArmillary = preparing !== null || (thinking && blocks.length > 0);
  if (showArmillary) desired.push(waitingEl);
  setWaitingLine(preparing && preparationText(preparing));
  const wanted = new Set(desired);
  desired.forEach((el, i) => {
    while (transcriptEl.children[i] && transcriptEl.children[i] !== el && !wanted.has(transcriptEl.children[i])) {
      transcriptEl.children[i].remove();
    }
    if (transcriptEl.children[i] !== el) {
      transcriptEl.insertBefore(el, transcriptEl.children[i] || null);
    }
  });
  while (transcriptEl.children.length > desired.length) {
    // The loop guard guarantees a last child exists.
    /** @type {Element} */ (transcriptEl.lastElementChild).remove();
  }
  if (showArmillary !== armillaryShown) {
    (showArmillary ? startArmillary : stopArmillary)();
    armillaryShown = showArmillary;
  }
  pinTranscript();
}

function renderBlock(block) {
  switch (block.kind) {
    case "user": {
      const { msg, bubble } = messageShell("msg user");
      bubble.textContent = block.text;
      msg.appendChild(messageActions(() => block.text, block.turn));
      return msg;
    }
    case "assistant": {
      const { msg, bubble } = messageShell("msg assistant");
      growProse(bubble, block);
      msg.appendChild(messageActions(() => block.raw + block.tail, null));
      return msg;
    }
    case "system": {
      const { msg, bubble } = messageShell("msg system");
      bubble.textContent = block.text;
      return msg;
    }
    case "notice": {
      const { msg, bubble } = messageShell("msg notice");
      bubble.textContent = block.text;
      return msg;
    }
    case "card": {
      const msg = document.createElement("div");
      msg.className = "msg";
      msg.appendChild(renderMarkCard(block.marks, block.rung, () => rotateRung(block)));
      return msg;
    }
    case "dial":
      return renderDialBlock(block);
  }
}

/** Shown on hover or focus; rewind only on a prompt that opened a turn, and only while
 * the transcript is `rewindable`.
 * @param {() => string} source the raw text, markdown and all @param {number | null} turn */
function messageActions(source, turn) {
  const bar = document.createElement("div");
  bar.className = "msg-actions";
  const copy = actionButton("copy", "msg-action", () => {
    const said = (/** @type {string} */ text) => {
      copy.textContent = text;
      setTimeout(() => { copy.textContent = "copy"; }, 1500);
    };
    navigator.clipboard.writeText(source()).then(() => said("copied"), () => said("copy failed"));
  });
  bar.appendChild(copy);
  if (turn !== null) {
    bar.appendChild(actionButton("rewind", "msg-action msg-rewind", () => requestRewind(turn)));
  }
  return bar;
}

function messageShell(cls) {
  const msg = document.createElement("div");
  msg.className = cls;
  const bubble = document.createElement("div");
  bubble.className = "bubble";
  msg.appendChild(bubble);
  return { msg, bubble };
}

// Intl compact notation gives 1.5K; the status line uses lowercase.
function formatK(n) {
  return n >= 1000 ? (n / 1000).toFixed(1) + "k" : String(n);
}

function formatUsage(p) {
  let s = formatK(p.input ?? 0) + " in · " + formatK(p.output ?? 0) + " out";
  if (p.dollars !== null) {
    s += " · $" + p.dollars.toFixed(2);
  }
  return s;
}

/** @param {import("./bindings/AgentStateDto.ts").AgentStateDto} state */
function stateText(state) {
  switch (state) {
    case "ready":
      return "";
    case "awaiting_model":
      return "Awaiting model…";
    case "evaluating":
      return "Evaluating…";
    case "waiting_on_agents":
      return "Waiting on agents…";
    default: {
      /** @type {never} */
      const unhandled = state;
      return unhandled;
    }
  }
}

/** @param {import("./chat-document.js").Stage} stage */
function preparationText(stage) {
  switch (stage.kind) {
    case "finishing_previous":
      return "Finishing the previous session…";
    case "booting":
      return "Starting the machine…";
    case "readying":
      return "Getting the assistant ready…";
    default: {
      /** @type {never} */
      const unhandled = stage;
      return unhandled;
    }
  }
}

/** A rewind changes the composer too, so conversation.js takes it.
 * @param {Exclude<import("./bindings/DesktopEvent.ts").DesktopEvent, { type: "rewound" }>} p */
export function onDesktopEvent(p) {
  switch (p.type) {
    case "human":
      closeStreamingProse();
      clearOpenDial();
      addUserMessage(p.text, p.turn);
      break;
    case "token":
      addToken(p.text);
      if (streamingProse) setThinking(false);
      break;
    case "open":
      setUnfinished(p.keep, p.text);
      if (streamingProse?.open) setThinking(false);
      break;
    case "boundary":
      endStep();
      break;
    case "state":
      // The state is said again mid-answer, when the mark must stay out.
      setPreparing(null);
      setThinking(p.state === "awaiting_model" && !streamingProse?.open);
      setStatus(stateText(p.state));
      break;
    case "preparing":
      if (p.stage.kind !== "reading_folder") setPreparing(p.stage);
      break;
    case "tool_call":
      setThinking(false);
      dialAddCall(p);
      break;
    case "harness_call":
      setThinking(false);
      dialAddHarness(p);
      break;
    case "card":
      setThinking(false);
      addCardBlock(p.marks);
      break;
    case "process_card":
      setThinking(false);
      dialAddProcessCard(p.marks);
      break;
    case "helpers":
      dialAddHelpers(p.busy);
      break;
    case "helper_done":
      dialAddHelperDone(p);
      break;
    case "usage":
      dialAddNote(formatUsage(p), "muted");
      break;
    case "stop_reason":
      dialAddNote("[stop: " + p.reason + "]", "muted");
      break;
    case "warning":
      setThinking(false);
      dialAddNote(p.message, "warn");
      break;
    case "error":
      setThinking(false);
      dialAddNote("error: " + p.message, "bad");
      break;
    case "provider_error":
      setThinking(false);
      dialAddReadout(p);
      break;
    // Stalled is always Warn: the exchange survived and its partial reply stands.
    case "stalled":
      setThinking(false);
      dialAddReadout(p);
      break;
    case "failure":
      setPreparing(null);
      setThinking(false);
      addSystemMessage(p.message);
      break;
    default: {
      /** @type {never} */
      const _unhandled = p;
      break;
    }
  }
}
