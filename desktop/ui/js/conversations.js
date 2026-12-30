import { $, actionButton, span } from "./dom.js";
import { confirmDialog } from "./core.js";
import { closeConversation, keepOpen, listConversations, listElsewhere, removeConversation } from "./ipc.js";
import { product } from "./product.js";

/** @typedef {import("./bindings/ConversationRow.ts").ConversationRow} ConversationRow */
/** @typedef {import("./bindings/ElsewhereRow.ts").ElsewhereRow} ElsewhereRow */
/** What the window does for the lists; `end` ends the conversation that it `holds`, `forget` drops what is unsent in one.
 * @typedef {{ open: (row: Pick<ConversationRow, "run" | "options" | "open">, place?: string) => void, create: () => void,
 *   holds: (key: string) => boolean, end: () => Promise<void>, forget: (key: string) => void }} Handlers */
/** Why a Close or Remove failed; said of a row no longer open only if `always`.
 * @typedef {{ text: string, always: boolean }} Failure */

/** By what the page knows a conversation elsewhere, for two places may use one name; one here goes by its folder.
 * @param {string} place @param {string} run */
export const keyOf = (place, run) => JSON.stringify([place, run]);

/** The key of the conversation in the window. @type {string | null} */
export let inHand = null;
/** Null until first listed. @type {ConversationRow[] | null} */
let rows = null;
/** Why the list, and why the setting, could not be had; else empty. */
let unread = "";
let unkept = "";
/** The setting as it was last read. */
let kept = "";
/** Those told to close, until they are listed as closed. @type {Set<string>} */
const closing = new Set();
/** @type {Map<string, Failure>} */
const failures = new Map();
/** The heading of each place, and what it last answered.
 * @typedef {{ details: HTMLDetailsElement, note: HTMLElement, list: HTMLElement, rows: ElsewhereRow[], asked: number }} Place */
/** @type {Map<string, Place>} */
const places = new Map();
/** @type {Handlers} */
let handlers;
// Numbers the listings, so that only the latest one's answer is drawn.
let listings = 0;
let retry = 0;

/** When a row was last used: today the time, this week the day, else the date.
 * @param {number} age in seconds @param {number} now @param {string} [locale] */
export function when(age, now, locale) {
  const then = new Date(now - age * 1000);
  /** @param {Date} d */
  const midnight = (d) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  // Rounded: a day may be an hour short or long.
  const days = Math.round((midnight(new Date(now)) - midnight(then)) / 864e5);
  /** @type {Intl.DateTimeFormatOptions} */
  const form = days <= 0 ? { hour: "numeric", minute: "2-digit" }
    : days < 7 ? { weekday: "long" }
    : { day: "numeric", month: "short", year: then.getFullYear() === new Date(now).getFullYear() ? undefined : "numeric" };
  return new Intl.DateTimeFormat(locale, form).format(then);
}

/** The choices of "Keep open for", with `idle` as written if it is none of them.
 * @param {string} idle @returns {[string, string][]} */
export function keepChoices(idle) {
  /** @type {[string, string][]} */
  const usual = [["5m", "5 minutes"], ["1d", "a day"], ["7d", "7 days"], ["never", "always"]];
  return usual.some(([value]) => value === idle) ? usual : [...usual, [idle, idle]];
}

/** The last part of a path. @param {string} path */
export const leaf = (path) => path.replace(/\/+$/, "").split("/").pop() || path;

/** @param {string | null} key */
export function hold(key) {
  inHand = key;
  draw();
}

export async function refreshList() {
  const mine = ++listings;
  const answer = await listConversations().then(
    (listed) => ({ listed, why: "" }),
    (err) => ({ listed: [], why: String(err) }),
  );
  if (mine !== listings) return;
  ({ listed: rows, why: unread } = answer);
  for (const run of closing) if (!rows.some((row) => row.run === run && row.open)) closing.delete(run);
  clearTimeout(retry);
  if (closing.size) retry = setTimeout(refreshList, 1000);
  draw();
}

/** Asks a place for its list, if its heading is open. @param {string} name */
export async function askPlace(name) {
  const place = places.get(name);
  if (!place?.details.open) return;
  const mine = ++place.asked;
  place.note.textContent = `Asking ${name}…`;
  const { listed, said } = await listElsewhere(name).then(
    (listed) => ({ listed, said: listed.length ? "" : "No conversation is open there." }),
    (err) => ({ listed: place.rows, said: String(err) }),
  );
  if (mine !== place.asked) return;
  place.rows = listed;
  place.note.textContent = said;
  draw();
}

/** A place's heading, closed; nothing is asked of the place until it is opened. @param {string} name */
export function heading(name) {
  const details = document.createElement("details");
  details.className = "place-list";
  const summary = document.createElement("summary");
  summary.textContent = name;
  const note = span("rows-note", "");
  note.setAttribute("role", "status");
  const list = document.createElement("ul");
  details.append(summary, note, list);
  details.addEventListener("toggle", () => askPlace(name));
  places.set(name, { details, note, list, rows: [], asked: 0 });
  return details;
}

/** @param {ConversationRow} row */
async function close({ run }) {
  failures.delete(run);
  closing.add(run);
  draw();
  try {
    const said = await (handlers.holds(run) ? handlers.end() : closeConversation(run));
    if (said) failures.set(run, { text: said, always: true });
  } catch (err) {
    failures.set(run, { text: String(err), always: false });
    closing.delete(run);
  }
  await refreshList();
}

/** @param {ConversationRow} row */
async function remove({ run }) {
  const sure = await confirmDialog("Its messages and answers are deleted from this computer for good. " +
    "Files that it gave you and that you have not saved are deleted too. " +
    "Your folders stay as they are.", { title: "Remove this conversation?", kind: "warning", okLabel: "Remove", cancelLabel: "Keep" });
  if (!sure) return;
  failures.delete(run);
  try {
    await removeConversation(run);
    if (run === inHand) handlers.create();
    handlers.forget(run);
  } catch (err) {
    failures.set(run, { text: String(err), always: true });
  }
  await refreshList();
}

/** A row of any list. @param {string} key @param {string} words @param {string | null} unfit
 * @param {string} about @param {HTMLElement | ""} state @param {HTMLButtonElement | ""} act @param {() => void} choose */
function item(key, words, unfit, about, state, act, choose) {
  const li = document.createElement("li");
  li.dataset.key = key;

  const main = actionButton("", "row-open", () => {
    if (unfit === null) choose();
  });
  // Not `disabled`: it stays focusable, so the reason it states can be reached.
  if (unfit !== null) main.setAttribute("aria-disabled", "true");
  if (key === inHand) main.setAttribute("aria-current", "true");
  main.append(span("row-words", words));
  if (unfit !== null) main.append(span("row-unfit", unfit));
  const line = span("row-about", "");
  line.append(span("row-folders", about), state);
  main.append(line);
  li.append(main, act);
  return li;
}

/** @param {ConversationRow} row */
function here(row) {
  const { run, words, folders, age, open, unfit } = row;
  const act = actionButton(open ? "Close" : "Remove", `row-act btn-mini ${open ? "close" : "remove"}`, () => open ? close(row) : remove(row));
  // Still there, so that a second click does not open what it closes.
  act.disabled = closing.has(run);
  if (open && unfit === null) act.title = "Close it. It can be opened again.";
  const state = closing.has(run) ? span("row-state", "Closing…")
    : open ? span("row-state open", "open")
    : span("row-state", when(age, Date.now()));
  const li = item(run, words ?? (unfit === null ? "Nothing said yet" : "Unreadable"), unfit, folders.join(", "),
    state, act, () => handlers.open(row));
  const failure = failures.get(run);
  if (failure && (failure.always || open)) {
    const alert = span("row-failure", failure.text);
    alert.setAttribute("role", "alert");
    li.append(alert);
  }
  return li;
}

/** @param {string} place @param {ElsewhereRow} row */
function there(place, { run, folder, model, works, unfit }) {
  const key = keyOf(place, run);
  const act = handlers.holds(key) ? actionButton("End", "row-act btn-mini close", handlers.end) : "";
  if (act) act.title = "End it. Other windows on it end too.";
  const state = unfit !== null ? "" : works ? span("row-state open", "working") : span("row-state", "at rest");
  const li = item(key, unfit === null ? leaf(folder) : run, unfit, model ?? "", state, act,
    () => handlers.open({ run, options: { runtime: "host", profile: null }, open: true }, place));
  li.title = folder;
  return li;
}

function draw() {
  const nav = $("conversations");
  // The keyboard keeps its place, but never on a button that has come to do another thing.
  const focused = nav.contains(document.activeElement) ? /** @type {HTMLElement} */ (document.activeElement) : null;
  const key = focused?.closest("li")?.dataset.key;
  $("conversations-list").replaceChildren(...(rows ?? []).map(here));
  for (const [name, { list, rows }] of places) list.replaceChildren(...rows.map((row) => there(name, row)));
  if (focused && key !== undefined) {
    const li = [...nav.querySelectorAll("li")].find((el) => el.dataset.key === key);
    const again = [...li?.querySelectorAll("button") ?? []].find((b) => !b.disabled && b.className === focused.className) ?? li?.querySelector(".row-open");
    /** @type {HTMLElement} */ (again ?? $("conversation-new")).focus();
  }
  $("conversations-note").textContent = unkept || unread || (rows?.length === 0 ? "No conversations yet." : "");
}

/** Reads the setting, or sets it. @param {string | null} idle */
async function keep(idle) {
  const select = /** @type {HTMLSelectElement} */ ($("keep-open"));
  try {
    kept = await keepOpen(idle);
    select.replaceChildren(...keepChoices(kept).map(([value, label]) => new Option(label, value)));
    unkept = "";
  } catch (err) {
    unkept = String(err);
  }
  select.value = kept;
  draw();
}

/** @param {Handlers} by */
export function initConversations(by) {
  handlers = by;
  $("conversations").hidden = false;
  $("conversations-list").after(...product.places.map(heading));
  $("conversation-new").addEventListener("click", handlers.create);
  $("keep-open").addEventListener("change", (e) => keep(/** @type {HTMLSelectElement} */ (e.target).value));
  addEventListener("focus", refreshList);
  setInterval(refreshList, 60_000);
  keep(null);
  refreshList();
}
