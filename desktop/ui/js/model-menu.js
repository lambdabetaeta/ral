/** @typedef {import("./bindings/ModelMenu.ts").ModelMenu} ModelMenu */
/** @typedef {{ key: string, model: string, label: string, reasoning: boolean }} ModelOption */

/** @type {ModelMenu | null} */
let latest = null;
/** @type {Set<(menu: ModelMenu | null) => void>} */
const listeners = new Set();

/** @param {ModelMenu | null} menu */
export function setModelMenu(menu) {
  latest = menu;
  for (const listener of listeners) listener(menu);
}

/** @returns {ModelMenu | null} */
export const getModelMenu = () => latest;

/** @param {(menu: ModelMenu | null) => void} listener */
export function onModelMenu(listener) {
  listeners.add(listener);
}

/** One option per listed account and model; keys are account ids, since labels may coincide.
 * @param {ModelMenu | null} menu @returns {ModelOption[]} */
export function flattenModelOptions(menu) {
  return (menu?.providers ?? []).flatMap((p) =>
    p.models.state === "listed"
      ? p.models.choices.map((m) => ({
          key: p.account,
          model: m.name,
          label: `${p.label} — ${m.name}`,
          reasoning: m.reasoning,
        }))
      : []
  );
}
