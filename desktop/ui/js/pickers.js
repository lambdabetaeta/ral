import { $ } from "./dom.js";
import { product } from "./product.js";
import { chosen, flattenModelOptions, optionLabel } from "./model-menu.js";

/** @typedef {import("./bindings/Choice.ts").Choice} Choice */
/** @typedef {import("./bindings/ModelMenu.ts").ModelMenu} ModelMenu */
/** @typedef {import("./model-menu.js").ModelOption} ModelOption */
/** A draft's pick is its own; a session switches live where the product allows it, else is locked.
 * @typedef {"draft" | "switch" | "locked"} Mode */

const modelSelect = /** @type {HTMLSelectElement} */ ($("model-select"));
const effortSelect = /** @type {HTMLSelectElement} */ ($("effort-select"));

/** The options as last drawn; the model select's values index them.
 * @type {ModelOption[]} */
let drawn = [];
/** The choice as last drawn.
 * @type {Choice | null} */
let standing = null;
/** @type {(choice: Choice) => void} */
let picked = () => {};

/** @param {(choice: Choice) => void} handler */
export function onPick(handler) {
  picked = handler;
}

/** A session shows the model in force even when the menu no longer lists it.
 * @param {ModelMenu | null} menu @param {Choice} choice @returns {ModelOption} */
function unlisted(menu, { account, model }) {
  const provider = menu?.providers.find((p) => p.account === account);
  // Unlisted models are not known to lack reasoning.
  return { key: account, model, label: optionLabel(provider?.label ?? account, model), reasoning: true, sees: true };
}

/** @param {ModelMenu | null} menu @param {Choice | null} choice @param {boolean} drafting */
function view(menu, choice, drafting) {
  const listed = flattenModelOptions(menu);
  /** @param {ModelOption} o */
  const named = (o) => choice !== null && o.key === choice.account && o.model === choice.model;
  const options = drafting || choice === null || listed.some(named) ? listed : [unlisted(menu, choice), ...listed];
  // Without a menu, the effort in force stands alone.
  const efforts = menu?.efforts ?? (choice?.effort ? [choice.effort] : []);
  return {
    options,
    model: options.find(named) ?? options[0],
    efforts,
    effort: efforts.find((e) => e === choice?.effort) ?? menu?.default_effort ?? "",
  };
}

/** What a draft would start with: its own choice if the menu lists it, else the first model at the
 * default effort; null while the menu lists nothing.
 * @param {ModelMenu | null} menu @param {Choice | null} choice @returns {Choice | null} */
export function resolve(menu, choice) {
  const { model, effort } = view(menu, choice, true);
  return model ? chosen(choice, model.key, model.model, effort) : null;
}

/** @param {ModelMenu | null} menu @param {Choice | null} choice @param {Mode} mode */
export function renderPickers(menu, choice, mode) {
  const { options, model, efforts, effort } = view(menu, choice, mode === "draft");
  drawn = options;
  standing = choice;
  modelSelect.replaceChildren(...options.map((o, i) => new Option(o.label, String(i))));
  modelSelect.value = String(options.indexOf(model));
  effortSelect.replaceChildren(...efforts.map((e) => new Option(e)));
  effortSelect.value = effort;
  // Of one that is being opened the model is not known yet.
  if (mode !== "draft" && choice === null) modelSelect.value = effortSelect.value = "";
  const open = mode !== "locked" && options.length > 0;
  modelSelect.disabled = !open;
  effortSelect.disabled = !open || model?.reasoning === false;
  $("pickers").title = mode === "locked" && !product.capabilities.mid_session_model_switch
    ? `${product.name} keeps one model for a whole conversation. Begin a new conversation to change it.`
    : "";
}

function pick() {
  const option = drawn[Number(modelSelect.value)];
  if (option) picked(chosen(standing, option.key, option.model, effortSelect.value));
}

modelSelect.addEventListener("change", pick);
effortSelect.addEventListener("change", pick);
