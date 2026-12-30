import { growProse } from "./prose.js";
import { bump, groups, live, onChange, rotateRung } from "./chat-document.js";
import { renderMarkCard } from "./card-renderer.js";
import { highlightRal } from "./ral-highlight.js";
import { waitingEl, setWaitingLine, startArmillary, stopArmillary } from "./armillary.js";
import { transcriptEl, pinTranscript } from "./core.js";
import { actionButton, span } from "./dom.js";
import { saveFile } from "./ipc.js";
import { image } from "./pictures.js";

/** @typedef {import("./chat-document.js").Block} Block */
/** @typedef {import("./bindings/Entry.ts").Entry} Entry */

/** @type {(turn: number) => void} */
let requestRewind = () => {};

/** @param {(turn: number) => void} fn */
export function onRewind(fn) {
  requestRewind = fn;
}

// Unchanged revisions retain their nodes and animations; replacements are marked settled.
const memo = new WeakMap();
/** The button that stands for the one that had the keyboard. @type {HTMLElement | undefined} */
let refocus;

/** @param {Block[]} group */
const costsOf = (group) => group.filter((block) => block.kind === "cost").map((block) => block.text);

/** @param {Block[]} group @param {number} helpers */
function project(group, helpers) {
  const [first] = group;
  const rev = group.reduce((latest, block) => Math.max(latest, block.rev), 0);
  const key = `${rev} ${group.length} ${helpers}`;
  const known = memo.get(first);
  if (known?.key === key) return known.el;
  // Update prose in place; settled markdown and typeset math must not be rebuilt.
  if (first.kind === "answer" && known) {
    growProse(/** @type {HTMLElement} */ (known.el.firstElementChild), first);
    known.el.querySelector(".msg-cost").textContent = costsOf(group).join(", ");
    known.key = key;
    return known.el;
  }
  const el = /** @type {HTMLElement} */ (renderGroup(group, helpers));
  if (known) {
    el.classList.add("settled");
    const at = [...known.el.querySelectorAll("button")].indexOf(document.activeElement);
    if (at >= 0) refocus = el.querySelectorAll("button")[at];
  }
  memo.set(first, { el, key });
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
  const drawn = groups();
  const now = typeof live === "string" ? null : live;
  const dial = drawn.findLast(([first]) => first.kind === "step");
  const desired = drawn.map((group) => project(group, group === dial ? now?.helpers ?? 0 : 0));
  const showArmillary = typeof live === "string" || (now?.state === "awaiting_model" && !drawn.at(-1)?.[0].open);
  if (showArmillary) desired.push(waitingEl);
  setWaitingLine(typeof live === "string" ? live : null);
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
  refocus?.focus({ preventScroll: true });
  refocus = undefined;
  if (showArmillary !== armillaryShown) {
    (showArmillary ? startArmillary : stopArmillary)();
    armillaryShown = showArmillary;
  }
  pinTranscript();
}

/** @param {Block[]} group @param {number} [helpers] those at work, for the last dial */
export function renderGroup(group, helpers = 0) {
  const [block] = group;
  switch (block.kind) {
    case "prompt": {
      const { msg, bubble } = messageShell("msg user");
      bubble.textContent = block.text;
      const actions = messageActions(() => block.text, block.turn);
      // One without words is its pictures alone, with nothing to copy.
      if (!block.text) {
        bubble.remove();
        actions.firstChild?.remove();
      }
      const pictures = group.slice(1).map(({ picture }, i) => {
        const img = image(picture, `Picture ${i + 1} of ${group.length - 1} in your message`);
        img.className = "sent-picture";
        // Until then it has no height.
        img.addEventListener("load", pinTranscript);
        return img;
      });
      msg.append(...pictures, actions);
      return msg;
    }
    case "answer": {
      const { msg, bubble } = messageShell("msg assistant");
      growProse(bubble, block);
      const actions = messageActions(() => block.text, null);
      actions.append(span("msg-cost", costsOf(group).join(", ")));
      msg.append(actions);
      return msg;
    }
    case "system":
    case "notice": {
      const { msg, bubble } = messageShell("msg " + block.kind);
      bubble.textContent = block.text;
      if (block.act) {
        const { label, run } = block.act;
        msg.append(actionButton(label, "btn-mini", () => {
          block.act = null;
          bump(block);
          run();
        }));
      }
      return msg;
    }
    case "card": {
      const msg = document.createElement("div");
      msg.className = "msg";
      msg.appendChild(renderMarkCard(block.marks, block.rung, () => rotateRung(block)));
      return msg;
    }
    case "file":
      return fileRow(block.run, block.name);
    case "step":
      return renderDial(group, helpers);
  }
}

const RUNG_LABELS = ["", "all steps", "all scripts"];

/** @param {Block[]} group @param {number} helpers */
function renderDial(group, helpers) {
  const [first] = group;
  const entries = group.flatMap((block) => block.entries);
  const costs = costsOf(group);
  const el = document.createElement("div");
  el.className = "dial";
  el.dataset.rung = String(first.rung);

  const head = document.createElement("button");
  head.type = "button";
  head.className = "dial-head";
  head.setAttribute("aria-expanded", String(first.rung > 0));
  head.addEventListener("click", () => rotateRung(first));

  const mark = span("dial-mark", "");
  mark.setAttribute("aria-hidden", "true");
  // The latest call, or without one the latest step that the body may hide.
  const latest = entries.findLast((e) => e.script !== null) ?? entries.findLast((e) => !e.urgent);
  const tip = latest?.head.map((s) => s.text).join("") ?? "";
  head.append(mark, span("dial-tip", tip), span("dial-rung", RUNG_LABELS[first.rung]));
  if (helpers) head.appendChild(span("dial-helpers", helpers + (helpers === 1 ? " helper" : " helpers")));

  const body = document.createElement("div");
  body.className = "dial-body";
  for (const entry of entries) {
    if (first.rung > 0 || entry.urgent) body.appendChild(renderEntry(entry, first.rung === 2 || entry.urgent));
  }
  if (first.rung === 2 && costs.length) {
    const box = span("dial-notes", "");
    box.append(...costs.map((text) => span("dial-note", text)));
    body.appendChild(box);
  }

  el.append(head, body);
  el.classList.toggle("empty-body", body.childElementCount === 0);
  return el;
}

/** Its head, and where it is `whole` the script and what is beneath. @param {Entry} entry @param {boolean} whole */
function renderEntry({ head, script, beneath }, whole) {
  const item = document.createElement("div");
  item.className = "dial-entry";
  const heading = renderMarkCard([{ mark: "text", spans: head }]);
  if (script !== null) heading.classList.add("dial-entry-head");
  item.append(heading);
  if (!whole) return item;
  if (script) {
    const pre = document.createElement("pre");
    pre.className = "dial-script";
    pre.textContent = script;
    highlightRal(pre);
    item.append(pre);
  }
  if (beneath.length) item.append(renderMarkCard(beneath));
  return item;
}

/** The name is whole, so that its ending shows. @param {string} run @param {string} name */
export function fileRow(run, name) {
  const msg = document.createElement("div");
  msg.className = "msg";
  const row = document.createElement("div");
  row.className = "mark-card file-row";
  /** @type {HTMLElement | null} */
  let failure = null;
  const save = actionButton("Save", "btn-mini", () => {
    save.disabled = true;
    failure?.remove();
    saveFile(run, name).then(
      (kept) => {
        const saved = span("file-saved", "Saved in Downloads as ");
        saved.append(span("role-code", kept));
        save.replaceWith(saved);
      },
      (err) => {
        failure = span("row-failure", String(err));
        failure.setAttribute("role", "alert");
        row.append(failure);
        save.disabled = false;
      },
    );
  });
  row.append(span("file-name role-path", name), save);
  msg.append(row);
  return msg;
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
