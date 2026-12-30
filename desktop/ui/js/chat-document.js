/** @typedef {import("./bindings/PageBlock.ts").PageBlock} PageBlock */
/** @typedef {import("./bindings/Entry.ts").Entry} Entry */
/** @typedef {import("./bindings/Live.ts").Live} Live */
/** @typedef {{ label: string, run: () => void }} Act */
/** A block as the page holds it: the fields of its `PageBlock`, or the window's own words.
 * @typedef {{ kind: PageBlock["kind"] | "system" | "notice", text: string, open: boolean, rung: number, rev: number,
 *   entries: Entry[], notes: Block[], act: Act | null, turn: number | null, run: string, name: string,
 *   picture: import("./pictures.js").Picture, marks: import("./bindings/MarkDto.ts").MarkDto[] }} Block */

let revs = 0;

/** @param {Block["kind"]} kind */
const blank = (kind) => /** @type {Block} */ (/** @type {Partial<Block>} */ (
  { kind, text: "", open: kind === "answer", rung: kind === "card" ? 1 : 0, entries: [], notes: [], rev: ++revs }));

/** The shell's list, each block at its place. @type {Block[]} */
let blocks = [];
/** The window's own words where there is no block to stand under. @type {Block[]} */
let top = [];
let unfinished = blank("answer");
/** What is waited for in words, or what is at work. @type {string | Live | null} */
export let live = null;

let changed = () => {};

/** @param {() => void} fn */
export function onChange(fn) {
  changed = fn;
}

export function resetDocument() {
  blocks = [];
  top = [];
  unfinished = blank("answer");
  live = null;
  changed();
}

/** The first `keep` blocks stand and no other; then each of `put` goes to its place.
 * @param {number} keep @param {[number, PageBlock][]} put */
export function setBlocks(keep, put) {
  blocks.length = keep;
  for (const [at, block] of put) {
    // The bubble that an answer was written in is the answer's.
    const drawn = blocks[at] ?? (block.kind === "answer" ? unfinished : blank(block.kind));
    if (drawn === unfinished) unfinished = blank("answer");
    const entries = block.kind === "step" ? [...drawn.entries.slice(0, block.keep), ...block.entries] : [];
    blocks[at] = Object.assign(drawn, block, { entries, open: false, rev: ++revs });
  }
  changed();
}

/** @param {string | Live | null} next */
export function setLive(next) {
  live = next;
  const now = typeof next === "string" ? null : next;
  const text = now ? (now.more ? unfinished.text : "") + now.text : unfinished.text;
  // A half answer stays when its attempt ends; it is only closed.
  if (text !== unfinished.text || (!now && unfinished.open)) unfinished.rev = ++revs;
  Object.assign(unfinished, { text, open: now !== null });
  changed();
}

/** What each kind is drawn with, where that stands last. @type {Partial<Record<Block["kind"], Block["kind"]>>} */
const joins = { picture: "prompt", step: "step" };

/** What is drawn, in order, a list for each element. Blanks open no bubble, and a cost no dial: it
 * stands in the last one since the prompt, or else with the first step or answer that comes. */
export function groups() {
  /** @type {Block[][]} */
  const drawn = [];
  /** @type {Block[] | null} */
  let dial = null;
  /** @type {Block[]} */
  const costs = [];
  for (const block of [...top, ...blocks.flatMap((b) => [b, ...b.notes]), unfinished]) {
    if (block.kind === "step" ? !block.entries.length : block.kind === "answer" && !block.text.trim()) continue;
    if (block.kind === "cost") {
      (dial ?? costs).push(block);
      continue;
    }
    let group = drawn.at(-1);
    if (group && group[0].kind === joins[block.kind]) group.push(block);
    else drawn.push(group = [block]);
    if (block.kind === "prompt") dial = null;
    if (block.kind === "step") dial = group;
    if (block.kind === "step" || block.kind === "answer") group.push(...costs.splice(0));
  }
  return drawn;
}

/** @param {Block["kind"]} kind @param {string} text @param {Act | null} act */
function note(kind, text, act) {
  (blocks.at(-1)?.notes ?? top).push(Object.assign(blank(kind), { text, act }));
  changed();
}

/** @param {string} text */
export const addSystemMessage = (text) => note("system", text, null);

/** Something the user did, recorded where it fell in the conversation; not an error.
 * One that asks has an `act`, whose button goes once it is clicked.
 * @param {string} text @param {Act | null} [act] */
export const addNotice = (text, act = null) => note("notice", text, act);

/** @param {Block} block */
export function bump(block) {
  block.rev = ++revs;
  changed();
}

/** @param {Block} block */
export function rotateRung(block) {
  block.rung = (block.rung + 1) % 3;
  bump(block);
}
