import { $ } from "./dom.js";
import { flattenModelOptions, getBootstrap, getModelMenu, onModelMenu } from "./product.js";

/** @typedef {import("./bindings/Opening.ts").Opening} Opening */
/** @typedef {import("./bindings/Choice.ts").Choice} Choice */
/** @typedef {import("./bindings/ModelMenu.ts").ModelMenu} ModelMenu */

/** @type {Opening | null} */
let activeOpening = null;
/** @type {Choice | null} */
let activeChoice = null;
let switchEnabled = false;
/** @type {((choice: Choice) => void) | null} */
let switchHandler = null;

/** @param {((choice: Choice) => void) | null} handler */
export function setModelSwitchHandler(handler) {
  switchHandler = handler;
}

/** @param {boolean} enabled */
export function setFactSwitchEnabled(enabled) {
  switchEnabled = enabled;
  renderSwitcher();
}

/** @param {Opening | null} opening @param {Choice | null} [choice] */
export function setFacts(opening, choice = null) {
  activeOpening = opening;
  if (choice) activeChoice = choice;
  else if (!opening) activeChoice = null;

  const model = opening?.model ?? "";
  const label = opening?.label ?? "";
  $("convo-model").textContent = model;
  $("convo-effort").textContent = opening?.effort ?? "";
  $("convo-model").title = label ? label + " · " + model : "";
  $("convo-facts").classList.toggle("ready", Boolean(opening));
  renderSwitcher();
}

function renderSwitcher() {
  const canSwitch = getBootstrap().capabilities.mid_session_model_switch;
  const modelSpan = $("convo-model");
  const effortSpan = $("convo-effort");
  const modelSelect = /** @type {HTMLSelectElement} */ ($("convo-model-switch"));
  const effortSelect = /** @type {HTMLSelectElement} */ ($("convo-effort-switch"));

  modelSpan.hidden = canSwitch;
  effortSpan.hidden = canSwitch;
  modelSelect.hidden = !canSwitch;
  effortSelect.hidden = !canSwitch;
  if (!canSwitch) return;

  const menu = getModelMenu();
  const options = flattenModelOptions(menu);
  modelSelect.replaceChildren();
  options.forEach((opt, i) => {
    const el = document.createElement("option");
    el.value = String(i);
    el.textContent = opt.label;
    modelSelect.appendChild(el);
  });

  let idx = activeChoice
    ? options.findIndex((o) => o.key === activeChoice?.account && o.model === activeChoice?.model)
    : -1;
  if (idx < 0 && activeOpening) {
    idx = options.findIndex((o) => o.providerLabel === activeOpening?.label && o.model === activeOpening?.model);
  }
  if (idx < 0 && activeOpening) {
    idx = options.findIndex((o) => o.model === activeOpening?.model);
  }
  if (idx >= 0) {
    modelSelect.value = String(idx);
  } else if (activeOpening) {
    const fallback = document.createElement("option");
    fallback.value = "-1";
    fallback.textContent = activeOpening.label
      ? `${activeOpening.label} — ${activeOpening.model}`
      : activeOpening.model;
    modelSelect.prepend(fallback);
    modelSelect.value = "-1";
  }

  const matched = idx >= 0 ? options[idx] : null;
  const efforts = menu?.efforts ?? [];
  const effortList = matched && !matched.reasoning
    ? [activeOpening?.effort ?? "none"]
    : (efforts.length ? efforts : (activeOpening?.effort ? [activeOpening.effort] : []));
  effortSelect.replaceChildren();
  for (const label of effortList) {
    const el = document.createElement("option");
    el.value = label;
    el.textContent = label;
    effortSelect.appendChild(el);
  }
  if (activeOpening?.effort && effortList.includes(activeOpening.effort)) {
    effortSelect.value = activeOpening.effort;
  }

  const ready = Boolean(activeOpening) && switchEnabled && options.length > 0;
  modelSelect.disabled = !ready;
  effortSelect.disabled = !ready || (matched !== null && !matched.reasoning);
}

function submitSwitch() {
  if (!switchHandler) return;
  const options = flattenModelOptions(getModelMenu());
  const modelSelect = /** @type {HTMLSelectElement} */ ($("convo-model-switch"));
  const effortSelect = /** @type {HTMLSelectElement} */ ($("convo-effort-switch"));
  const opt = options[Number(modelSelect.value)];
  if (!opt) return;
  switchHandler({
    account: opt.key,
    model: opt.model,
    effort: effortSelect.value || activeOpening?.effort || null,
  });
}

$("convo-model-switch").addEventListener("change", submitSwitch);
$("convo-effort-switch").addEventListener("change", submitSwitch);
onModelMenu(() => renderSwitcher());

export function setStatus(text) {
  const el = $("convo-status");
  el.textContent = "";
  if (!text) return;
  const spinner = document.createElement("span");
  spinner.className = "spinner";
  spinner.setAttribute("aria-hidden", "true");
  el.append(spinner, text);
}
