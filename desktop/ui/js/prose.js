import { renderAssistantMarkdown, mathClosed } from "./math.js";
import { highlightCode } from "./code-highlight.js";
import { mountLiveFrames, holdLiveFrames } from "./live.js";
import { product } from "./product.js";

// Render each settled markdown block once; rebuild only the open tail as tokens arrive.

// The source each bubble has settled.
const settled = new WeakMap();

export function growProse(bubble, block) {
  try {
    grow(bubble, block);
  } catch (err) {
    // Such as nesting that is deeper than the parser goes.
    console.error(err);
    const plain = document.createElement("pre");
    plain.textContent = block.text;
    bubble.replaceChildren(plain);
    settled.delete(bubble);
  }
}

function grow(bubble, block) {
  let done = settled.get(bubble) ?? "";
  // None of it is settled, or the answer was made again.
  if (!done || !block.text.startsWith(done)) {
    bubble.replaceChildren();
    done = "";
  }
  const rest = block.text.slice(done.length);
  const cut = block.open ? settleAt(rest) : rest.length;
  const live = liveTail(bubble);
  if (cut) live.before(renderChunk(rest.slice(0, cut)));
  settled.set(bubble, done + rest.slice(0, cut));
  if (!block.open) {
    live.remove();
    return;
  }
  const nodes = renderAssistantMarkdown(rest.slice(cut));
  if (product.capabilities.live_pages) holdLiveFrames(nodes);
  live.replaceChildren(nodes);
  placeCaret(live);
}

function liveTail(bubble) {
  const found = bubble.querySelector(":scope > .live");
  if (found) return found;
  const live = document.createElement("div");
  live.className = "live";
  bubble.appendChild(live);
  return live;
}

// Highlight and run only settled code; a changing tail would re-run it per token.
function renderChunk(src) {
  const nodes = renderAssistantMarkdown(src);
  highlightCode(nodes);
  if (product.capabilities.live_pages) mountLiveFrames(nodes);
  return nodes;
}

// Of whole lines alone: a last `2` may yet be the next item of the list before it.
export function settleAt(tail) {
  const tokens = marked.lexer(tail.slice(0, tail.lastIndexOf("\n") + 1));
  if (tokens.length < 2) return 0;
  const settled = tokens.slice(0, openFrom(tokens)).map((t) => t.raw).join("");
  // marked's tokens must partition the source; otherwise no cut is sound.
  if (!tail.startsWith(settled)) return 0;
  return mathClosed(settled) ? settled.length : 0;
}

// Lists and indented code join across blank lines, so a trailing run stays open together.
const CONTINUABLE = new Set(["list", "code"]);

function openFrom(tokens) {
  let open = skipBlank(tokens, tokens.length - 1);
  if (open < 0) return 0;
  while (CONTINUABLE.has(tokens[open].type)) {
    const before = skipBlank(tokens, open - 1);
    if (before < 0 || tokens[before].type !== tokens[open].type) break;
    open = before;
  }
  return open;
}

function skipBlank(tokens, at) {
  while (at >= 0 && tokens[at].type === "space") at -= 1;
  return at;
}

// Place the writing front after the final word; never descend into KaTeX layout.
function placeCaret(live) {
  let host = live;
  for (let last = lastContent(host); descendable(last); last = lastContent(host)) host = last;
  const caret = document.createElement("span");
  caret.className = "caret";
  caret.setAttribute("aria-hidden", "true");
  host.appendChild(caret);
}

// Skip the whitespace between blocks; trailing text must stop the descent.
function lastContent(node) {
  let last = node.lastChild;
  while (last?.nodeType === Node.TEXT_NODE && !last.data.trim()) last = last.previousSibling;
  return last;
}

const descendable = (n) => n?.nodeType === Node.ELEMENT_NODE && n.hasChildNodes() && !n.classList.contains("katex");
