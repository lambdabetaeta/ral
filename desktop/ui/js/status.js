import { $ } from "./dom.js";
import { product } from "./product.js";
import { flattenModelOptions, getModelMenu, onModelMenu } from "./model-menu.js";

/** @typedef {import("./bindings/Opening.ts").Opening} Opening */
/** @typedef {import("./bindings/Choice.ts").Choice} Choice */

/** The model in force; every render of the switcher shows it. */
/** @type {Opening | null} */
let activeOpening = null;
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

/** @param {Opening | null} opening */
export function setFacts(opening) {
  activeOpening = opening;
  $("convo-model").textContent = opening?.model ?? "";
  $("convo-effort").textContent = opening?.effort ?? "";
  $("convo-model").title = opening ? opening.label + " · " + opening.model : "";
  $("convo-facts").classList.toggle("ready", Boolean(opening));
  renderSwitcher();
}

function renderSwitcher() {
  const canSwitch = product.capabilities.mid_session_model_switch;
  const modelSelect = /** @type {HTMLSelectElement} */ ($("convo-model-switch"));
  const effortSelect = /** @type {HTMLSelectElement} */ ($("convo-effort-switch"));
  $("convo-model").hidden = canSwitch;
  $("convo-effort").hidden = canSwitch;
  modelSelect.hidden = !canSwitch;
  effortSelect.hidden = !canSwitch;
  if (!canSwitch) return;

  const opening = activeOpening;
  const menu = getModelMenu();
  const options = flattenModelOptions(menu);
  modelSelect.replaceChildren(...options.map((opt, i) => option(String(i), opt.label)));
  const idx = opening ? options.findIndex((o) => o.key === opening.account && o.model === opening.model) : -1;
  if (idx >= 0) {
    modelSelect.value = String(idx);
  } else if (opening) {
    // The menu does not list the model in force; show it, unselectable once left.
    modelSelect.prepend(option("-1", `${opening.label} — ${opening.model}`));
    modelSelect.value = "-1";
  }

  const matched = idx >= 0 ? options[idx] : null;
  const efforts = menu?.efforts ?? [];
  const effortList = opening && (matched?.reasoning === false || efforts.length === 0) ? [opening.effort] : efforts;
  effortSelect.replaceChildren(...effortList.map((label) => option(label, label)));
  if (opening && effortList.includes(opening.effort)) effortSelect.value = opening.effort;

  const ready = opening !== null && switchEnabled && options.length > 0;
  modelSelect.disabled = !ready;
  effortSelect.disabled = !ready || matched?.reasoning === false;
}

/** @param {string} value @param {string} label */
function option(value, label) {
  const el = document.createElement("option");
  el.value = value;
  el.textContent = label;
  return el;
}

function submitSwitch() {
  const opt = flattenModelOptions(getModelMenu())[Number(/** @type {HTMLSelectElement} */ ($("convo-model-switch")).value)];
  if (!switchHandler || !opt) return;
  switchHandler({
    account: opt.key,
    model: opt.model,
    effort: /** @type {HTMLSelectElement} */ ($("convo-effort-switch")).value,
  });
}

$("convo-model-switch").addEventListener("change", submitSwitch);
$("convo-effort-switch").addEventListener("change", submitSwitch);
onModelMenu(renderSwitcher);

/** @param {string} text */
export function setStatus(text) {
  const el = $("convo-status");
  el.textContent = "";
  if (!text) return;
  const spinner = document.createElement("span");
  spinner.className = "spinner";
  spinner.setAttribute("aria-hidden", "true");
  el.append(spinner, text);
}
