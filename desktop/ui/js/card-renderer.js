// As the terminal has them: rows shared by a half-open card, and those that each file has at the least.
const DIFF_PEEK_ROWS = 10, DIFF_LEAST_ROWS = 5;

/**
 * @param {import("./bindings/MarkDto.ts").MarkDto[]} marks
 * @param {number} rung
 * @param {(() => void) | null} onCycle
 */
export function renderMarkCard(marks, rung = 2, onCycle = null) {
  const card = document.createElement("div");
  card.className = "mark-card";
  let room = rung === 2 ? Infinity : DIFF_PEEK_ROWS;
  for (const m of marks || []) {
    if (m.mark === "diff") {
      const el = diffFrame(m.path, diffRows(m.hunks), m.added, m.removed, rung > 0, onCycle);
      if (rung > 0) room -= appendDiffRows(el, m.hunks, m.added + m.removed, Math.max(room, DIFF_LEAST_ROWS));
      card.appendChild(el);
    } else {
      card.appendChild(renderMark(m));
    }
  }
  return card;
}

/** @param {Exclude<import("./bindings/MarkDto.ts").MarkDto, { mark: "diff" }>} m */
function renderMark(m) {
  switch (m.mark) {
    case "text": return renderTextMark(m);
    case "measure": return renderMeasureMark(m);
    case "fields": return renderFieldsMark(m);
    case "raw": return renderRawMark(m);
    default: {
      /** @type {never} */
      const _unhandled = m;
      const el = document.createElement("pre");
      el.className = "raw-mark";
      el.textContent = JSON.stringify(m);
      return el;
    }
  }
}

function roleSpan(span) {
  const el = document.createElement("span");
  el.className = "role-" + (span.role || "plain");
  el.textContent = span.text;
  return el;
}

function renderTextMark(m) {
  const p = document.createElement("p");
  p.className = "mark-text";
  for (const span of m.spans || []) p.appendChild(roleSpan(span));
  return p;
}

/** @param {Record<string, any>} m */
function renderMeasureMark(m) {
  const row = document.createElement("div");
  row.className = "measure-row";
  const label = document.createElement("span");
  label.className = "measure-label";
  label.textContent = m.label;
  row.append(label, ...measureValue(m.readout));
  return row;
}

/** @param {Record<string, any>} readout */
function measureValue({ value, max, unit }) {
  const meter = document.createElement("span");
  meter.className = "meter";
  const fill = document.createElement("span");
  fill.className = "meter-fill";
  const size = Math.max(0, value);
  // No max draws a logarithmic bar; one of 0 or less, an empty one.
  const part = max == null ? Math.log2(size + 1) / 32 : max > 0 ? size / max : 0;
  fill.style.width = Math.min(100, 100 * part) + "%";
  meter.appendChild(fill);

  const text = document.createElement("span");
  text.className = "measure-readout";
  text.textContent = String(value) + (max == null ? "" : "/" + max) + (unit ? " " + unit : "");
  return [meter, text];
}

function renderFieldsMark(m) {
  const grid = document.createElement("div");
  grid.className = "fields";
  for (const row of m.rows || []) {
    const label = document.createElement("div");
    label.className = "f-label";
    label.textContent = row.label;
    grid.appendChild(label);

    const value = document.createElement("div");
    value.className = "f-value";
    if (row.value && row.value.inline) {
      for (const span of row.value.inline) value.appendChild(roleSpan(span));
    } else if (row.value && row.value.readout) {
      const bare = document.createElement("div");
      bare.className = "measure-row";
      bare.append(...measureValue(row.value.readout));
      value.appendChild(bare);
    }
    grid.appendChild(value);
  }
  return grid;
}

/** @param {Record<string, any>[]} hunks */
const diffRows = (hunks) => hunks.flatMap((h) => h.rows || []);

/** @param {string} path @param {Record<string, any>[]} rows @param {number} added @param {number} removed
 * @param {boolean} expanded @param {(() => void) | null} onCycle */
function diffFrame(path, rows, added, removed, expanded, onCycle) {
  const container = document.createElement("div");
  container.className = "diff";
  if (rows.every((r) => r.tag === rows[0].tag)) container.classList.add("uniform");

  const head = document.createElement(onCycle ? "button" : "div");
  head.className = "diff-head";
  if (onCycle) {
    head.setAttribute("type", "button");
    head.setAttribute("aria-expanded", String(expanded));
    head.addEventListener("click", onCycle);
  }
  head.append(renderDiffPath(path), renderDiffCounts(added, removed));
  container.appendChild(head);
  return container;
}

/** @param {string} path */
function renderDiffPath(path) {
  const el = document.createElement("span");
  el.className = "role-path";
  const dirLen = path.lastIndexOf("/") + 1;
  if (dirLen > 0) {
    const dir = document.createElement("span");
    dir.className = "diff-dir";
    dir.textContent = path.slice(0, dirLen);
    el.appendChild(dir);
  }
  const base = document.createElement("span");
  base.className = "diff-base";
  base.textContent = path.slice(dirLen);
  el.appendChild(base);
  return el;
}

const DIFF_BAR_CELLS = 5;

/**
 * Proportional, but a nonzero side always keeps at least one cell.
 * @param {number} add
 * @param {number} del
 * @returns {("add" | "del" | "none")[]}
 */
function diffBarCells(add, del) {
  if (add + del === 0) return Array(DIFF_BAR_CELLS).fill("none");
  const lo = add > 0 ? 1 : 0;
  const hi = DIFF_BAR_CELLS - (del > 0 ? 1 : 0);
  const addCells = Math.min(hi, Math.max(lo, Math.round((DIFF_BAR_CELLS * add) / (add + del))));
  return Array.from({ length: DIFF_BAR_CELLS }, (_, i) => (i < addCells ? "add" : "del"));
}

/**
 * @param {number} add
 * @param {number} del
 */
function renderDiffCounts(add, del) {
  const counts = document.createElement("span");
  counts.className = "diff-counts";
  const addN = document.createElement("span");
  addN.className = "diff-add-n";
  addN.textContent = "+" + add;
  const delN = document.createElement("span");
  delN.className = "diff-del-n";
  delN.textContent = "−" + del;
  const bar = document.createElement("span");
  bar.className = "diff-bar";
  for (const tag of diffBarCells(add, del)) {
    const cell = document.createElement("span");
    cell.className = "diff-bar-cell " + tag;
    bar.appendChild(cell);
  }
  counts.append(addN, delN, bar);
  return counts;
}

/** Up to `room` rows, ending in an elision where they stop short of the `changed` lines counted.
 * @param {HTMLElement} container @param {Record<string, any>[]} hunks @param {number} changed @param {number} room */
function appendDiffRows(container, hunks, changed, room) {
  let shown = 0;
  let maxNo = 0;
  for (const [i, hunk] of hunks.entries()) {
    if (shown === room) break;
    if (i > 0) container.appendChild(elisionRow());
    let oldNo = hunk.old;
    let newNo = hunk.new;
    for (const row of hunk.rows || []) {
      if (shown === room) break;
      const line = document.createElement("div");
      line.className = "diff-row " + (row.tag === "add" ? "add" : row.tag === "del" ? "del" : "ctx");

      const gutter = document.createElement("span");
      gutter.className = "gutter";
      maxNo = Math.max(maxNo, row.tag === "del" ? oldNo : newNo);
      if (row.tag === "del") {
        gutter.textContent = oldNo + "−";
        oldNo++;
      } else if (row.tag === "add") {
        gutter.textContent = newNo + "+";
        newNo++;
      } else {
        gutter.textContent = newNo + " ";
        oldNo++;
        newNo++;
      }
      line.appendChild(gutter);

      const segs = document.createElement("span");
      segs.className = "diff-segs";
      for (const seg of row.segs || []) {
        if (seg.emph) {
          const em = document.createElement("em");
          em.className = "seg-emph";
          em.textContent = seg.text;
          segs.appendChild(em);
        } else {
          segs.appendChild(document.createTextNode(seg.text));
        }
      }
      line.appendChild(segs);
      container.appendChild(line);
      shown++;
    }
  }
  const rows = diffRows(hunks);
  const kept = rows.filter((r) => r.tag === "add" || r.tag === "del").length;
  if (shown < rows.length || kept < changed) container.appendChild(elisionRow());
  container.style.setProperty("--gutter-digits", String(String(maxNo).length));
  return shown;
}

function elisionRow() {
  const row = document.createElement("div");
  row.className = "diff-row elision";
  const gutter = document.createElement("span");
  gutter.className = "gutter";
  gutter.textContent = "⋮";
  row.appendChild(gutter);
  return row;
}

function renderRawMark(m) {
  const pre = document.createElement("pre");
  pre.className = "raw-mark";
  pre.textContent = m.text;
  return pre;
}
