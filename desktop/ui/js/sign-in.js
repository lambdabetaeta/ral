import { $, screens, showError, clearError } from "./dom.js";
import { openUrl, signIn, cancelSignIn, onSignInStep, onSignInDone } from "./ipc.js";
import { loadAccounts } from "./accounts.js";
import { getBootstrap, pickLoginMethod } from "./product.js";

/** @typedef {import("./bindings/SignInService.ts").SignInService} SignInService */
/** @typedef {import("./bindings/SignInMethod.ts").SignInMethod} SignInMethod */
/** @typedef {import("./bindings/SignInServiceInfo.ts").SignInServiceInfo} SignInServiceInfo */

// One running OAuth flow at a time; its key identifies the active button to cancel.
/** @type {string | null} */
let activeKey = null;
let startEmphasizesSignIn = false;

const SIGN_IN_LINES = ["sign-in-say", "accounts-say"];

const loginKey = (service, method) => `${service}:${method ?? "default"}`;

function showSignInError(text) {
  if (screens.accounts.classList.contains("active")) showError("accounts-error", text);
  else showError("start-error", text);
}

/** @param {string} text @param {string | null} [link] */
function saySignIn(text, link = null) {
  for (const id of SIGN_IN_LINES) fillSignInLine($(id), text, link);
}

function fillSignInLine(el, text, link) {
  el.textContent = text || "";
  if (text && link) {
    const anchor = document.createElement("span");
    anchor.className = "sign-in-link";
    anchor.textContent = link;
    anchor.addEventListener("click", () => {
      openUrl(link).catch((err) => showSignInError(String(err)));
    });
    el.appendChild(document.createElement("br"));
    el.appendChild(anchor);
  }
  el.classList.toggle("show", Boolean(text));
}

/** @param {string} serviceLabel @param {SignInMethod[]} methods @param {SignInMethod} method @param {boolean} compact */
function methodLabel(serviceLabel, methods, method, compact) {
  if (methods.length <= 1) {
    return `Sign in with ${serviceLabel}`;
  }
  const via = method === "browser" ? "Browser" : "One-time code";
  return compact ? `${serviceLabel} (${via})` : `Sign in via ${via.toLowerCase()}`;
}

/** @param {SignInServiceInfo} service @param {SignInMethod} method @param {string} cls @param {boolean} compact */
function loginButton(service, method, cls, compact) {
  const key = loginKey(service.id, method);
  const runningHere = activeKey === key;
  const b = document.createElement("button");
  b.type = "button";
  b.className = cls;
  b.textContent = runningHere
    ? "Stop signing in"
    : methodLabel(service.label, service.methods, method, compact);
  b.disabled = activeKey !== null && !runningHere;
  b.addEventListener("click", () => startSignIn(service, method));
  return b;
}

/** @param {boolean} [needsSignIn] */
export function renderSignInControls(needsSignIn) {
  if (typeof needsSignIn === "boolean") startEmphasizesSignIn = needsSignIn;
  const logins = getBootstrap().logins;
  const singlePrimary = logins.length === 1 && logins[0].methods.length === 1;

  const startHolder = $("start-logins");
  startHolder.replaceChildren();
  for (const service of logins) {
    for (const method of service.methods) {
      const cls = singlePrimary && startEmphasizesSignIn ? "btn-primary" : "btn-quiet";
      startHolder.appendChild(loginButton(service, method, cls, true));
    }
  }

  const accountsHolder = $("accounts-logins");
  accountsHolder.replaceChildren();
  for (const service of logins) {
    const card = document.createElement("div");
    card.className = "account";

    const head = document.createElement("div");
    head.className = "account-head";
    const name = document.createElement("h2");
    name.className = "account-name";
    name.textContent = service.label;
    head.appendChild(name);

    const note = document.createElement("p");
    note.className = "account-note";
    note.textContent = service.methods.includes("device")
      ? `Sign in to ${service.label} using a one-time code${service.methods.includes("browser") ? " or browser" : ""}.`
      : `Sign in with ${service.label} in your browser to use your subscription instead of a key.`;

    const actions = document.createElement("div");
    actions.className = "row-actions";
    for (const method of service.methods) {
      actions.appendChild(loginButton(service, method, "btn-quiet", false));
    }

    card.append(head, note, actions);
    accountsHolder.appendChild(card);
  }
}

/** @param {SignInServiceInfo} service @param {SignInMethod | null} preferred */
async function startSignIn(service, preferred) {
  const method = pickLoginMethod(service, preferred);
  const key = loginKey(service.id, method);
  if (activeKey === key) {
    cancelSignIn().catch((err) => showSignInError(String(err)));
    return;
  }
  if (activeKey !== null) return;
  clearError("start-error");
  clearError("accounts-error");
  activeKey = key;
  renderSignInControls();
  saySignIn(method === "device" ? "Requesting a sign-in code…" : "Opening your browser…");
  try {
    await signIn(service.id, method);
  } catch (err) {
    activeKey = null;
    renderSignInControls();
    saySignIn("");
    showSignInError(String(err));
  }
}

onSignInStep((step) => {
  saySignIn(step.say, step.link);
});

// The menu event precedes completion, so the named account is already on offer.
onSignInDone((done) => {
  activeKey = null;
  renderSignInControls();
  if (done.outcome === "signed_in") {
    saySignIn(
      done.replaced
        ? "Signed in again as " + done.label + "."
        : "Signed in as " + done.label + "."
    );
    if (screens.accounts.classList.contains("active")) loadAccounts();
  } else {
    saySignIn("");
    showSignInError(done.reason || "The sign-in did not finish.");
  }
});
