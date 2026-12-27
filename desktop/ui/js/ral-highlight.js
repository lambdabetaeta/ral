import { ralTokens } from "./ipc.js";

// Cache exact source strings; highlight bubbles only after settlement to avoid a new key per token.
/** @type {Map<string, import("./bindings/RalToken.ts").RalToken[]>} */
const cache = new Map();
const CACHE_MAX = 64;

// Build text nodes from model output; discard a late response if the element text has changed.
/** @param {Element} el */
export async function highlightRal(el) {
  const src = el.textContent ?? "";
  const tokens = cache.get(src) ?? await fetchTokens(src);
  if (el.textContent !== src) return;
  // One by one: a call takes only so many arguments.
  el.replaceChildren();
  for (const token of tokens) el.append(tokenNode(token));
}

/** @param {string} src */
async function fetchTokens(src) {
  const tokens = await ralTokens(src);
  cache.set(src, tokens);
  for (const oldest of cache.keys()) {
    if (cache.size <= CACHE_MAX) break;
    cache.delete(oldest);
  }
  return tokens;
}

/** @param {import("./bindings/RalToken.ts").RalToken} token */
function tokenNode({ text, class: name }) {
  if (name === null) return text;
  const span = document.createElement("span");
  span.className = `tok-${name}`;
  span.textContent = text;
  return span;
}
