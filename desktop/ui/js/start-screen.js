import { $, showError, clearError } from "./dom.js";
import { listModels, onModelsRefreshed, chooseFolders } from "./ipc.js";
import { enterConversation } from "./conversation.js";
import {
  flattenModelOptions,
  getBootstrap,
  isProfileReadOnly,
  productWordmark,
  resolveStartOptions,
  setModelMenu,
} from "./product.js";
import { renderSignInControls } from "./sign-in.js";

/** @typedef {import("./bindings/RuntimeMode.ts").RuntimeMode} RuntimeMode */
/** @typedef {import("./bindings/ProfileId.ts").ProfileId} ProfileId */
/** @typedef {import("./product.js").ModelOption} ModelOption */

// One option per account/model; keys are ids because display labels may coincide.
/** @type {ModelOption[]} */
let assistantOptions = [];
let defaultEffortLabel = "";
/** @type {RuntimeMode} */
let selectedRuntime = "host";
/** @type {ProfileId | null} */
let selectedProfile = null;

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

function syncStartOptionsUi() {
  const boot = getBootstrap();
  const options = resolveStartOptions(boot, selectedRuntime, selectedProfile);
  selectedRuntime = options.runtime;
  selectedProfile = options.profile;

  const vmBtn = /** @type {HTMLButtonElement} */ ($("runtime-vm"));
  const hostBtn = /** @type {HTMLButtonElement} */ ($("runtime-host"));
  vmBtn.disabled = !boot.vm_available;
  vmBtn.classList.toggle("active", options.runtime === "vm");
  hostBtn.classList.toggle("active", options.runtime === "host");
  vmBtn.setAttribute("aria-pressed", String(options.runtime === "vm"));
  hostBtn.setAttribute("aria-pressed", String(options.runtime === "host"));

  const runtimeNote = $("runtime-note");
  runtimeNote.textContent = !boot.vm_available
    ? (boot.vm_unavailable_reason || "VM execution is unavailable on this computer.")
    : "";
  runtimeNote.classList.toggle("show", Boolean(runtimeNote.textContent));

  const profileSelect = /** @type {HTMLSelectElement} */ ($("profile-select"));
  if (options.profile) profileSelect.value = options.profile;
  const activeProfile = boot.profiles.find((p) => p.id === options.profile);
  const summary = $("profile-summary");
  summary.textContent = activeProfile ? activeProfile.summary : "";
  summary.classList.toggle("show", Boolean(summary.textContent));

  $("pick-folder").textContent = isProfileReadOnly(options)
    ? "Choose read-only folders…"
    : "Choose folders…";
}

function renderProductChrome() {
  const boot = getBootstrap();
  document.title = boot.name;
  document.documentElement.dataset.product = boot.product;
  const banner = $("product-banner");
  banner.textContent = productWordmark(boot.product, boot.name);
  banner.setAttribute("aria-label", boot.name);
  $("product-lede").textContent = boot.tagline;

  selectedRuntime = boot.default_runtime;
  selectedProfile = boot.default_profile;

  const profileField = $("profile-field");
  const profileSelect = /** @type {HTMLSelectElement} */ ($("profile-select"));
  profileSelect.replaceChildren();
  for (const profile of boot.profiles) {
    const opt = document.createElement("option");
    opt.value = profile.id;
    opt.textContent = profile.label;
    profileSelect.appendChild(opt);
  }
  profileField.style.display = boot.profiles.length > 0 ? "" : "none";
  syncStartOptionsUi();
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

for (const mode of /** @type {const} */ (["vm", "host"])) {
  $(`runtime-${mode}`).addEventListener("click", () => {
    if (mode === "vm" && !getBootstrap().vm_available) return;
    selectedRuntime = mode;
    syncStartOptionsUi();
  });
}

$("profile-select").addEventListener("change", (event) => {
  selectedProfile = /** @type {ProfileId} */ (/** @type {HTMLSelectElement} */ (event.target).value);
  syncStartOptionsUi();
});

export async function initStartScreen() {
  renderProductChrome();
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
  const options = resolveStartOptions(getBootstrap(), selectedRuntime, selectedProfile);
  const readOnly = isProfileReadOnly(options);
  enterConversation(picked.map(({ path }) => ({ path, read_only: readOnly })), choice, options);
});
