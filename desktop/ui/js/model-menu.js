import { listModels, onModelsRefreshed } from "./ipc.js";

/** @typedef {import("./bindings/ModelMenu.ts").ModelMenu} ModelMenu */
/** @typedef {{ key: string, model: string, label: string, reasoning: boolean, sees: boolean }} ModelOption */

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

/** @typedef {import("./bindings/Choice.ts").Choice} Choice */

/** `model` of `account` at `effort`: `standing` whole when it names them already, so that what
 * else it carries (the upstreams) lasts until another model is picked.
 * @param {Choice | null} standing @param {string} account @param {string} model
 * @param {string | null} effort @returns {Choice} */
export function chosen(standing, account, model, effort) {
  return standing?.account === account && standing.model === model
    ? { ...standing, effort }
    : { account, model, effort };
}

/** A draft's choice: the remembered model once the menu lists it, at the effort `choice` stands
 * on; else `choice`. An unlisted one is kept back, not adopted: a later listing may name it.
 * @param {ModelMenu | null} menu @param {Choice | null} remembered @param {Choice | null} choice
 * @returns {Choice | null} */
export function rememberedOr(menu, remembered, choice) {
  const listed = remembered !== null && flattenModelOptions(menu)
    .some((o) => o.key === remembered.account && o.model === remembered.model);
  return listed ? { ...remembered, effort: choice?.effort ?? null } : choice;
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
          sees: m.sees,
        }))
      : []
  );
}

/** Whether the model sees pictures, as far as the menu knows. @param {ModelMenu | null} menu @param {Choice} choice */
export const sees = (menu, { account, model }) =>
  flattenModelOptions(menu).find((o) => o.key === account && o.model === model)?.sees ?? true;
