import { bootstrap } from "./ipc.js";

/** @typedef {import("./bindings/ProductBootstrap.ts").ProductBootstrap} ProductBootstrap */
/** @typedef {import("./bindings/RuntimeMode.ts").RuntimeMode} RuntimeMode */
/** @typedef {import("./bindings/ProfileId.ts").ProfileId} ProfileId */
/** @typedef {import("./bindings/StartOptions.ts").StartOptions} StartOptions */
/** @typedef {import("./bindings/SignInServiceInfo.ts").SignInServiceInfo} SignInServiceInfo */
/** @typedef {import("./bindings/SignInMethod.ts").SignInMethod} SignInMethod */
/** @typedef {import("./bindings/ModelMenu.ts").ModelMenu} ModelMenu */
/** @typedef {import("./bindings/MarkDto.ts").MarkDto} MarkDto */
/** @typedef {import("./bindings/TenureId.ts").TenureId} TenureId */
/** @typedef {Extract<MarkDto, { mark: "diff" }>} DiffMark */
/** @typedef {{ key: string, model: string, label: string, providerLabel: string, reasoning: boolean }} ModelOption */

const SYNOD_BANNER = [
  " ██████   ██    ██  ██    ██   ██████   ██████  ",
  "██    ██  ██    ██  ███   ██  ██    ██  ██   ██ ",
  "██         ██  ██   ████  ██  ██    ██  ██    ██",
  " ██████     ████    ██ ██ ██  ██    ██  ██    ██",
  "      ██     ██     ██  ████  ██    ██  ██    ██",
  "██    ██     ██     ██   ███  ██    ██  ██   ██ ",
  " ██████      ██     ██    ██   ██████   ██████  ",
].join("\n");

const EXARCH_BANNER = [
  "██████  ██    ██    ████    ██████    ██████  ██    ██",
  "██       ██  ██    ██  ██   ██   ██  ██       ██    ██",
  "██        ████    ██    ██  ██   ██  ██       ██    ██",
  "█████      ██     ████████  ██████   ██       ████████",
  "██        ████    ██    ██  ██  ██   ██       ██    ██",
  "██       ██  ██   ██    ██  ██   ██  ██       ██    ██",
  "██████  ██    ██  ██    ██  ██   ██   ██████  ██    ██",
].join("\n");

/** @type {ProductBootstrap} */
const FALLBACK = {
  product: "desktop",
  name: "Assistant",
  tagline: "Work together in your folders.",
  default_runtime: "host",
  default_profile: null,
  profiles: [],
  logins: [{ id: "openai-chatgpt", label: "ChatGPT", methods: ["browser"] }],
  vm_available: false,
  vm_unavailable_reason: null,
  capabilities: {
    live_pages: false,
    diff_review: false,
    mid_session_model_switch: false,
  },
};

/** @type {ProductBootstrap} */
let current = FALLBACK;
/** @type {Promise<ProductBootstrap> | null} */
let bootPromise = null;

/** @type {ModelMenu | null} */
let latestMenu = null;
/** @type {Set<(menu: ModelMenu | null) => void>} */
const menuListeners = new Set();

/** @returns {ProductBootstrap} */
export const getBootstrap = () => current;

/** @returns {Promise<ProductBootstrap>} */
export function initProduct() {
  if (!bootPromise) {
    bootPromise = bootstrap()
      .then((b) => {
        current = b;
        return b;
      })
      .catch(() => current);
  }
  return bootPromise;
}

/** @param {string} slug @param {string} name */
export function productWordmark(slug, name) {
  if (slug === "synod") return SYNOD_BANNER;
  if (slug === "exarch") return EXARCH_BANNER;
  return name.toUpperCase();
}

/** @param {ModelMenu | null} menu */
export function setModelMenu(menu) {
  latestMenu = menu;
  for (const listener of menuListeners) listener(menu);
}

/** @returns {ModelMenu | null} */
export const getModelMenu = () => latestMenu;

/** @param {(menu: ModelMenu | null) => void} listener */
export function onModelMenu(listener) {
  menuListeners.add(listener);
  if (latestMenu !== null) listener(latestMenu);
  return () => menuListeners.delete(listener);
}

/** @param {ModelMenu | null} menu @returns {ModelOption[]} */
export function flattenModelOptions(menu) {
  return ((menu && menu.providers) || []).flatMap((p) =>
    p.models.state === "listed"
      ? p.models.choices.map((m) => ({
          key: p.account,
          model: m.name,
          label: `${p.label} — ${m.name}`,
          providerLabel: p.label,
          reasoning: m.reasoning,
        }))
      : []
  );
}

/** @param {ProductBootstrap} boot @param {RuntimeMode} runtime @param {ProfileId | null} profile @returns {StartOptions} */
export function resolveStartOptions(boot, runtime, profile) {
  const resolvedRuntime = boot.vm_available ? runtime : "host";
  const hasProfile = boot.profiles.some((p) => p.id === profile);
  const resolvedProfile = boot.profiles.length > 0
    ? (hasProfile ? /** @type {ProfileId} */ (profile) : (boot.default_profile ?? boot.profiles[0].id))
    : null;
  return { runtime: resolvedRuntime, profile: resolvedProfile };
}

/** @param {StartOptions | null} options */
export const isProfileReadOnly = (options) => options?.profile === "read-only";

/** @param {SignInServiceInfo} service @param {SignInMethod | null} preferred @returns {SignInMethod | null} */
export function pickLoginMethod(service, preferred) {
  if (preferred && service.methods.includes(preferred)) return preferred;
  return service.methods[0] ?? null;
}

/** @param {TenureId} tenure @param {string} relPath */
export const diffKey = (tenure, relPath) => `${tenure}:${relPath}`;

/**
 * Accumulates normalized diff hunks keyed by `(tenure, rel_path)`.
 * @param {Map<string, DiffMark>} acc
 * @param {MarkDto[]} marks
 * @returns {boolean}
 */
export function accumulateDiffs(acc, marks) {
  let changed = false;
  for (const mark of marks || []) {
    if (mark.mark !== "diff" || mark.tenure === null || mark.tenure === undefined) continue;
    const key = diffKey(mark.tenure, mark.rel_path);
    const existing = acc.get(key);
    const hunks = mark.hunks || [];
    if (existing) {
      existing.hunks = [...existing.hunks, ...hunks];
    } else {
      acc.set(key, {
        mark: "diff",
        path: mark.rel_path || mark.path,
        rel_path: mark.rel_path,
        tenure: mark.tenure,
        hunks: [...hunks],
      });
    }
    changed = true;
  }
  return changed;
}

/** @param {Map<string, DiffMark>} acc @param {TenureId} tenure @param {string} filePath @param {string | null} [renameFrom] @returns {DiffMark | null} */
export function diffForFile(acc, tenure, filePath, renameFrom = null) {
  return acc.get(diffKey(tenure, filePath))
    ?? (renameFrom ? acc.get(diffKey(tenure, renameFrom)) ?? null : null);
}
