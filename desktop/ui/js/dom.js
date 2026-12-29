// Held before anything is drawn, so no id that is drawn later can stand for the app's own.
const held = new Map(Array.from(document.querySelectorAll("[id]"), (el) => [el.id, el]));
/** @type {(id: string) => HTMLElement} */
export const $ = (id) => /** @type {HTMLElement} */ (held.get(id));
export const screens = {
  splash: $("screen-splash"),
  conversation: $("screen-conversation"),
  failed: $("screen-failed"),
};

/** @param {keyof typeof screens} name */
export function show(name) {
  for (const [key, el] of Object.entries(screens)) el.classList.toggle("active", key === name);
}

/** @param {string} className @param {string} text */
export function span(className, text) {
  const el = document.createElement("span");
  el.className = className;
  el.textContent = text;
  return el;
}

export function actionButton(label, cls, handler) {
  const b = document.createElement("button");
  b.type = "button";
  b.className = cls;
  b.textContent = label;
  b.addEventListener("click", handler);
  return b;
}

export function showError(id, text) {
  const el = $(id);
  el.textContent = text;
  el.classList.add("show");
}

export function clearError(id) {
  $(id).classList.remove("show");
}
