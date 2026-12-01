import { $, show, showError, clearError } from "./dom.js";
import { listModels, onModelsRefreshed, chooseFolders } from "./ipc.js";
import { enterConversation } from "./conversation.js";
import { product, readOnly } from "./product.js";
import { flattenModelOptions, setModelMenu } from "./model-menu.js";
import { renderSignInControls } from "./sign-in.js";

/** @typedef {import("./bindings/Profile.ts").Profile} Profile */
/** @typedef {import("./bindings/StartOptions.ts").StartOptions} StartOptions */
/** @typedef {import("./model-menu.js").ModelOption} ModelOption */

// One option per account/model; keys are ids because display labels may coincide.
/** @type {ModelOption[]} */
let assistantOptions = [];
let defaultEffortLabel = "";

const vmRadio = /** @type {HTMLInputElement} */ ($("runtime-vm"));
const hostRadio = /** @type {HTMLInputElement} */ ($("runtime-host"));
const profileSelect = /** @type {HTMLSelectElement} */ ($("profile-select"));

function currentAssistantSelection() {
  if (assistantOptions.length === 0) return null;
  const opt = assistantOptions[Number(/** @type {HTMLSelectElement} */ ($("assistant-select")).value)];
  return opt ? { key: opt.key, model: opt.model } : null;
}

/** @param {import("./bindings/ProviderChoice.ts").ProviderChoice[]} providers @param {boolean} loading */
function emptyMenuNote(providers, loading) {
  if (providers.length === 0) {
    return "No assistant account is set up on this computer yet. Sign in below to begin, or add an API key under Accounts.";
  }
  if (loading) {
    return "Loading the models your accounts offer…";
  }
  const failures = providers.flatMap((p) => p.models.state === "failed" ? [p.label + ": " + p.models.reason] : []);
  return failures.length > 0
    ? "Could not list the models your accounts offer (" + failures.join("; ") + "). Check your connection, or sign in again."
    : "Your accounts list no models to work with. Sign in with another account, or add an API key under Accounts.";
}

/** @returns {Profile | null} */
const chosenProfile = () => product.profiles.find((p) => p.id === profileSelect.value) ?? null;

/** The controls hold the choice; the shell normalizes it. @returns {StartOptions} */
const startOptions = () => ({ runtime: vmRadio.checked ? "vm" : "host", profile: chosenProfile()?.id ?? null });

function renderProfile() {
  const summary = $("profile-summary");
  summary.textContent = chosenProfile()?.summary ?? "";
  summary.classList.toggle("show", Boolean(summary.textContent));
  $("pick-folder").textContent = readOnly(startOptions()) ? "Choose read-only folders…" : "Choose folders…";
}

function renderProductChrome() {
  document.title = product.name;
  document.documentElement.dataset.product = product.product;
  $("product-banner").setAttribute("aria-label", product.name);
  $("product-lede").textContent = product.tagline;

  vmRadio.disabled = !product.vm_available;
  (product.default_runtime === "vm" ? vmRadio : hostRadio).checked = true;
  const runtimeNote = $("runtime-note");
  runtimeNote.textContent = product.vm_unavailable_reason ?? "";
  runtimeNote.classList.toggle("show", product.vm_unavailable_reason !== null);

  profileSelect.replaceChildren(...product.profiles.map((profile) => {
    const opt = document.createElement("option");
    opt.value = profile.id;
    opt.textContent = profile.label;
    return opt;
  }));
  profileSelect.value = product.default_profile ?? "";
  $("profile-field").style.display = product.profiles.length > 0 ? "" : "none";
  renderProfile();
}

/** @param {import("./bindings/ModelMenu.ts").ModelMenu | null} menu */
function renderPicker(menu) {
  setModelMenu(menu);
  const providers = (menu && menu.providers) || [];
  const efforts = (menu && menu.efforts) || [];
  defaultEffortLabel = (menu && menu.default_effort) || defaultEffortLabel;

  const previousAssistant = currentAssistantSelection();
  const previousEffort = assistantOptions.length
    ? /** @type {HTMLSelectElement} */ ($("effort-select")).value
    : null;

  assistantOptions = flattenModelOptions(menu);

  const select = /** @type {HTMLSelectElement} */ ($("assistant-select"));
  select.replaceChildren();
  assistantOptions.forEach((opt, i) => {
    const el = document.createElement("option");
    el.value = String(i);
    el.textContent = opt.label;
    select.appendChild(el);
  });

  const survivedIdx = previousAssistant
    ? assistantOptions.findIndex((o) => o.key === previousAssistant.key && o.model === previousAssistant.model)
    : -1;
  if (assistantOptions.length > 0) select.value = String(Math.max(survivedIdx, 0));

  // Keep the picker visible when a deliberate selection survives a refresh.
  const selectedBeyondFirst = survivedIdx > 0;
  $("assistant-field").style.display =
    assistantOptions.length >= 2 || selectedBeyondFirst ? "" : "none";

  const effortSelect = /** @type {HTMLSelectElement} */ ($("effort-select"));
  effortSelect.replaceChildren();
  efforts.forEach((label) => {
    const el = document.createElement("option");
    el.value = label;
    el.textContent = label;
    effortSelect.appendChild(el);
  });
  effortSelect.value = previousEffort !== null && efforts.includes(previousEffort) ? previousEffort : defaultEffortLabel;

  $("effort-field").style.display = providers.length > 0 ? "" : "none";

  const nothingToRunWith = assistantOptions.length === 0;
  const loading = providers.some((p) => p.models.state === "loading");
  const needsSignIn = nothingToRunWith && !loading;
  $("menu-note").textContent = nothingToRunWith ? emptyMenuNote(providers, loading) : "";
  $("menu-note").classList.toggle("show", nothingToRunWith);
  $("actions").classList.toggle("needs-sign-in", needsSignIn);
  /** @type {HTMLButtonElement} */ ($("pick-folder")).disabled = nothingToRunWith;
  $("pick-folder").className = needsSignIn ? "btn-quiet" : "btn-primary";
  renderSignInControls(needsSignIn);

  updateEffortDisabled();
}

// Disable effort only when the selected model is positively known not to support it.
function updateEffortDisabled() {
  const hidden = $("assistant-field").style.display === "none";
  const idx = hidden ? 0 : Number(/** @type {HTMLSelectElement} */ ($("assistant-select")).value);
  const opt = assistantOptions[idx];
  /** @type {HTMLSelectElement} */ ($("effort-select")).disabled = Boolean(opt) && !opt.reasoning;
}

$("assistant-select").addEventListener("change", updateEffortDisabled);

profileSelect.addEventListener("change", renderProfile);

export async function initStartScreen() {
  renderProductChrome();
  show("start");
  let menu = null;
  try {
    menu = await listModels();
  } catch (err) {
    // No sign-in can repair the startup credential scrub failure.
    showError("start-error", String(err));
  }
  renderPicker(menu);
  onModelsRefreshed(renderPicker);
}

// A hidden single-option picker still supplies a choice; an empty menu supplies null.
function currentChoice() {
  if (assistantOptions.length === 0) return null;
  const hidden = $("assistant-field").style.display === "none";
  const idx = hidden ? 0 : Number(/** @type {HTMLSelectElement} */ ($("assistant-select")).value);
  const opt = assistantOptions[idx];
  if (!opt) return null;
  const effort = $("effort-field").style.display === "none"
    ? defaultEffortLabel
    : /** @type {HTMLSelectElement} */ ($("effort-select")).value;
  return { account: opt.key, model: opt.model, effort };
}

$("pick-folder").addEventListener("click", async () => {
  clearError("start-error");
  let picked;
  try {
    picked = await chooseFolders();
  } catch (err) {
    showError("start-error", String(err));
    return;
  }
  if (picked.length === 0) return;
  // The menu can empty while the folder dialog is open.
  const choice = currentChoice();
  if (!choice) {
    showError("start-error", "Which assistant should answer? None is on offer yet — sign in, or wait for its models to load.");
    return;
  }
  const options = startOptions();
  const read_only = readOnly(options);
  enterConversation(picked.map(({ path }) => ({ path, read_only })), choice, options);
});
