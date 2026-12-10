import { listModels, onModelsRefreshed } from "./ipc.js";

/** @typedef {import("./bindings/ModelMenu.ts").ModelMenu} ModelMenu */
/** @typedef {{ key: string, model: string, label: string, reasoning: boolean }} ModelOption */

/** @type {ModelMenu | null} */
let latest = null;
/** @type {Set<(menu: ModelMenu | null) => void>} */
const listeners = new Set();

/** @param {ModelMenu | null} menu */
function setModelMenu(menu) {
  latest = menu;
  for (const listener of listeners) listener(menu);
}

/** Follows the shell's refreshes, then lists the models once. A failed listing leaves the menu empty
 * and is returned, for the caller to show.
 * @returns {Promise<string | null>} */
export async function loadModelMenu() {
  // Following first, the refresh the listing starts is always heard; once one is, the cached listing is stale.
  let refreshed = false;
  await onModelsRefreshed((menu) => {
    refreshed = true;
    setModelMenu(menu);
  });
  try {
    const listed = await listModels();
    if (!refreshed) setModelMenu(listed);
    return null;
  } catch (err) {
    if (!refreshed) setModelMenu(null);
    return String(err);
  }
}

/** @returns {ModelMenu | null} */
export const getModelMenu = () => latest;

/** @param {(menu: ModelMenu | null) => void} listener */
export function onModelMenu(listener) {
  listeners.add(listener);
}

/** @param {string} provider @param {string} model */
export const optionLabel = (provider, model) => `${provider} · ${model}`;

/** One option per listed account and model; keys are account ids, since labels may coincide.
 * @param {ModelMenu | null} menu @returns {ModelOption[]} */
export function flattenModelOptions(menu) {
  return (menu?.providers ?? []).flatMap((p) =>
    p.models.state === "listed"
      ? p.models.choices.map((m) => ({
          key: p.account,
          model: m.name,
          label: optionLabel(p.label, m.name),
          reasoning: m.reasoning,
        }))
      : []
  );
}
