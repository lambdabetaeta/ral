import { $, showError, clearError, actionButton } from "./dom.js";
import { openUrl, signIn, cancelSignIn, listAccounts, onSignInStep, onSignInDone } from "./ipc.js";
import { product } from "./product.js";

/** @typedef {import("./bindings/Account.ts").Account} Account */
/** @typedef {import("./bindings/SignInMethod.ts").SignInMethod} SignInMethod */
/** @typedef {import("./bindings/SignInServiceInfo.ts").SignInServiceInfo} SignInServiceInfo */
/** @typedef {import("./bindings/SignInStep.ts").SignInStep} SignInStep */
/** Per service, its new account then each signed-in one; `account` is null for the new one.
 * @typedef {{ service: SignInServiceInfo, account: Account | null }} Row */

// The fixed columns, as /login lays them out.
/** @type {SignInMethod[]} */
const METHODS = ["browser", "device"];
const NOUNS = { browser: "browser", device: "one-time code" };

const dialog = /** @type {HTMLDialogElement} */ ($("accounts"));
const grid = /** @type {HTMLTableElement} */ ($("login-grid"));

/** @type {Row[]} */
let rows = [];
let cursor = 0;
/** The column last chosen; a row without it falls back to its first.
 * @type {SignInMethod} */
let column = "browser";
/** The one flow the backend runs; it is ours until its `done` arrives, even once cancelled.
 * @type {{ key: string, method: SignInMethod, step: SignInStep | null, cancelled: boolean } | null} */
let running = null;

/** Rows are redrawn from fresh listings; a row's identity is its service and account.
 * @param {Row} row */
const keyOf = ({ service, account }) => `${service.id}:${account?.id ?? ""}`;

/** @param {number} at */
const methodAt = (at) => {
  const offered = rows[at].service.methods;
  return offered.includes(column) ? column : offered[0];
};

/** @param {Account[]} accounts */
export function renderLogins(accounts) {
  $("sign-in").hidden = product.logins.length === 0;
  rows = product.logins.flatMap((service) => [
    { service, account: null },
    ...accounts.filter((account) => account.login === service.id).map((account) => ({ service, account })),
  ]);
  cursor = Math.max(0, Math.min(cursor, rows.length - 1));
  drawGrid();
}

function drawGrid() {
  const groups = product.logins.map((service) => {
    const body = document.createElement("tbody");
    rows.forEach((row, at) => {
      if (row.service === service) body.appendChild(gridRow(row, at));
    });
    return body;
  });
  const focused = grid.contains(document.activeElement);
  grid.replaceChildren(...groups);
  if (focused) cell(cursor)?.focus();
}

/** @param {Row} row @param {number} at */
function gridRow(row, at) {
  const tr = document.createElement("tr");
  const lead = document.createElement("th");
  lead.scope = "row";
  lead.className = "login-service";
  lead.textContent = row.account === null ? row.service.label : "";
  const name = document.createElement("td");
  name.className = "login-account" + (row.account === null ? " new" : "");
  name.textContent = row.account?.label ?? "new account";
  tr.append(lead, name);
  for (const method of METHODS) {
    const td = document.createElement("td");
    if (row.service.methods.includes(method)) td.appendChild(methodButton(row, at, method));
    tr.appendChild(td);
  }
  return tr;
}

/** @param {Row} row @param {number} at @param {SignInMethod} method */
function methodButton(row, at, method) {
  const b = actionButton(NOUNS[method], "login-method", () => start(at, method));
  b.dataset.row = String(at);
  b.dataset.method = method;
  b.tabIndex = at === cursor && method === methodAt(at) ? 0 : -1;
  b.disabled = running !== null;
  b.classList.toggle("running", running?.key === keyOf(row) && running.method === method);
  b.setAttribute("aria-label",
    `Sign in to ${row.service.label}, ${row.account?.label ?? "a new account"}, by ${NOUNS[method]}`);
  b.addEventListener("focus", () => {
    cursor = at;
  });
  return b;
}

/** Arrow keys work from the moment the dialog opens. */
export function focusLogins() {
  if (rows.length > 0 && running === null) cell(cursor)?.focus();
}

/** Back to the grid once a flow ends, unless the user has moved on within the dialog. */
function regainFocus() {
  const at = document.activeElement;
  if (dialog.open && (at === null || at === document.body || grid.contains(at))) {
    cell(cursor)?.focus();
  }
}

/** @param {number} at */
const cell = (at) => /** @type {HTMLButtonElement | null} */ (
  grid.querySelector(`[data-row="${at}"][data-method="${methodAt(at)}"]`));

// The cursor moves as in /login: rows wrap, and columns wrap among what the row offers.
grid.addEventListener("keydown", (e) => {
  if (rows.length === 0 || running !== null) return;
  const n = rows.length;
  switch (e.key) {
    case "ArrowDown":
      cursor = (cursor + 1) % n;
      break;
    case "ArrowUp":
      cursor = (cursor + n - 1) % n;
      break;
    case "ArrowLeft":
    case "ArrowRight": {
      const offered = rows[cursor].service.methods;
      const step = e.key === "ArrowRight" ? 1 : offered.length - 1;
      column = offered[(offered.indexOf(methodAt(cursor)) + step) % offered.length];
      break;
    }
    default:
      return;
  }
  e.preventDefault();
  drawGrid();
});

/** @param {number} at @param {SignInMethod} method */
async function start(at, method) {
  if (running !== null) return;
  const row = rows[at];
  [cursor, column] = [at, method];
  clearError("login-error");
  running = { key: keyOf(row), method, step: null, cancelled: false };
  drawProgress(true);
  drawGrid();
  try {
    await signIn(row.service.id, method, row.account?.id ?? null);
  } catch (err) {
    running = null;
    drawProgress();
    drawGrid();
    regainFocus();
    showError("login-error", String(err));
  }
}

function cancel() {
  if (running === null || running.cancelled) return;
  const flow = running;
  flow.cancelled = true;
  drawProgress();
  cancelSignIn().catch((err) => {
    // The flow runs on, so Cancel and closing the dialog must be able to try again.
    if (running !== flow) return;
    flow.cancelled = false;
    drawProgress();
    showError("login-error", "Could not cancel the sign-in: " + String(err));
  });
}

// Esc closes the dialog: what it started stops with it, and what it said is cleared.
dialog.addEventListener("close", () => {
  if (running !== null) {
    cancel();
    return;
  }
  $("login-progress").replaceChildren();
  clearError("login-error");
});

/** @param {(string | Node)[]} parts */
function line(...parts) {
  const p = document.createElement("p");
  p.append(...parts);
  return p;
}

/** @param {string} text */
function copyButton(text) {
  const b = actionButton("Copy", "btn-mini", () => {
    navigator.clipboard.writeText(text).then(
      () => { b.textContent = "Copied"; },
      (err) => showError("login-error", "Could not copy to the clipboard: " + String(err)),
    );
  });
  return b;
}

/** @param {string} url */
const link = (url) => actionButton(url, "login-link", () => {
  openUrl(url).catch((err) => showError("login-error", String(err)));
});

/** What the running flow waits for, said once per step; nothing ticks.
 * @param {boolean} [focus] whether Cancel takes the focus, as it keeps it across steps */
function drawProgress(focus = false) {
  const box = $("login-progress");
  const refocus = focus || box.contains(document.activeElement);
  if (running === null) {
    box.replaceChildren();
    return;
  }
  const { method, step, cancelled } = running;
  const parts = cancelled ? [line("Cancelling the sign-in…")] : stepLines(method, step);
  const stop = actionButton("Cancel", "btn-mini", cancel);
  stop.disabled = cancelled;
  box.replaceChildren(...parts, stop);
  if (refocus) stop.focus();
}

/** @param {SignInMethod} method @param {SignInStep | null} step */
function stepLines(method, step) {
  if (step === null) {
    return [line(method === "device" ? "Requesting a one-time code…" : "Opening your browser…")];
  }
  switch (step.phase) {
    case "awaiting_browser":
      return [
        line("Finish signing in in your browser. If no window opened, open this link:"),
        line(link(step.url), " ", copyButton(step.url)),
      ];
    case "awaiting_device": {
      const code = document.createElement("span");
      code.className = "login-code";
      code.textContent = step.code;
      return [
        line("Open ", link(step.url), " and enter this code:"),
        line(code, " ", copyButton(step.code)),
        line(`It expires in ${step.expires_in}.`),
      ];
    }
    case "exchanging_code":
      return [line("Signing you in…")];
    default: {
      /** @type {never} */
      const unhandled = step;
      return unhandled;
    }
  }
}

// Steps are kept while cancelling, so a refused cancellation shows where the flow is.
onSignInStep((step) => {
  if (running === null) return;
  running.step = step;
  drawProgress();
});

// The menu event precedes completion, so the named account is already on offer.
onSignInDone(async (done) => {
  const cancelled = running?.cancelled ?? false;
  running = null;
  drawProgress();
  drawGrid();
  regainFocus();
  if (done.outcome === "failed") {
    if (!cancelled) showError("login-error", done.reason || "The sign-in did not finish.");
    return;
  }
  $("login-progress").append(line((done.replaced ? "Signed in again as " : "Signed in as ") + done.label + "."));
  try {
    renderLogins((await listAccounts()).accounts);
  } catch (err) {
    showError("login-error", String(err));
  }
});
