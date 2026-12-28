import { $, actionButton, span } from "./dom.js";
import { confirmDialog } from "./core.js";
import { closeConversation, keepOpen, listConversations, removeConversation } from "./ipc.js";

/** @typedef {import("./bindings/ConversationRow.ts").ConversationRow} ConversationRow */
/** What the window does for the list; `end` ends the one in hand if it is `run`'s and still going, else null.
 * @typedef {{ open: (row: ConversationRow) => void, create: () => void, end: (run: string) => Promise<string> | null }} Handlers */
/** Why a Close or Remove failed; said of a row no longer open only if `always`.
 * @typedef {{ text: string, always: boolean }} Failure */

/** The run of the conversation in the window. @type {string | null} */
export let inHand = null;
/** Null until first listed. @type {ConversationRow[] | null} */
let rows = null;
/** Why the list, and why the setting, could not be had; else empty. */
let unread = "";
let unkept = "";
/** Those told to close, until they are listed as closed. @type {Set<string>} */
const closing = new Set();
/** @type {Map<string, Failure>} */
const failures = new Map();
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

/** @param {string | null} run */
export function hold(run) {
  inHand = run;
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

/** @param {ConversationRow} row */
async function close({ run }) {
  failures.delete(run);
  closing.add(run);
  draw();
  try {
    const said = await (handlers.end(run) ?? closeConversation(run));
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
    "Your folders stay as they are.", { title: "Remove this conversation?", kind: "warning", okLabel: "Remove", cancelLabel: "Keep" });
  if (!sure) return;
  failures.delete(run);
  try {
    await removeConversation(run);
    if (run === inHand) handlers.create();
  } catch (err) {
    failures.set(run, { text: String(err), always: true });
  }
  await refreshList();
}

/** @param {ConversationRow} row */
function item(row) {
  const { run, words, folders, age, open, unfit } = row;
  const li = document.createElement("li");
  li.dataset.run = run;

  const main = actionButton("", "row-open", () => {
    if (unfit === null) handlers.open(row);
  });
  // Not `disabled`: it stays focusable, so the reason it states can be reached.
  if (unfit !== null) main.setAttribute("aria-disabled", "true");
  if (run === inHand) main.setAttribute("aria-current", "true");
  main.append(span("row-words", words ?? (unfit === null ? "Nothing said yet" : "Unreadable")));
  if (unfit !== null) main.append(span("row-unfit", unfit));
  const about = span("row-about", "");
  about.append(span("row-folders", folders.join(", ")), closing.has(run) ? span("row-state", "Closing…")
    : open ? span("row-state open", "open")
    : span("row-state", when(age, Date.now())));
  main.append(about);
  li.append(main);

  if (!closing.has(run)) {
    const act = actionButton(open ? "Close" : "Remove", `row-act btn-mini ${open ? "close" : "remove"}`, () => open ? close(row) : remove(row));
    if (open && unfit === null) act.title = "Close it. It can be opened again.";
    li.append(act);
  }
  const failure = failures.get(run);
  if (failure && (failure.always || open)) {
    const alert = span("row-failure", failure.text);
    alert.setAttribute("role", "alert");
    li.append(alert);
  }
  return li;
}

function draw() {
  const list = $("conversations-list");
  // The keyboard keeps its place, but never on a button that has come to do another thing.
  const focused = list.contains(document.activeElement) ? /** @type {HTMLElement} */ (document.activeElement) : null;
  const run = focused?.closest("li")?.dataset.run;
  list.replaceChildren(...(rows ?? []).map(item));
  if (focused) {
    const li = [...list.children].find((el) => /** @type {HTMLElement} */ (el).dataset.run === run);
    const again = [...li?.querySelectorAll("button") ?? []].find((b) => b.className === focused.className) ?? li?.querySelector(".row-open");
    /** @type {HTMLElement} */ (again ?? $("conversation-new")).focus();
  }
  $("conversations-note").textContent = unkept || unread || (rows?.length === 0 ? "No conversations yet." : "");
}

/** Reads the setting, or sets it. @param {string | null} idle */
async function keep(idle) {
  try {
    const set = await keepOpen(idle);
    const select = /** @type {HTMLSelectElement} */ ($("keep-open"));
    select.replaceChildren(...keepChoices(set).map(([value, label]) => new Option(label, value)));
    select.value = set;
    unkept = "";
  } catch (err) {
    unkept = String(err);
  }
  draw();
}

/** @param {Handlers} by */
export function initConversations(by) {
  handlers = by;
  $("conversations").hidden = false;
  $("conversation-new").addEventListener("click", handlers.create);
  $("keep-open").addEventListener("change", (e) => keep(/** @type {HTMLSelectElement} */ (e.target).value));
  addEventListener("focus", refreshList);
  setInterval(refreshList, 60_000);
  keep(null);
  refreshList();
}
