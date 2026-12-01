import { $, actionButton } from "./dom.js";
import { openFile } from "./ipc.js";
import { accounted } from "./folders.js";
import { renderMarkCard } from "./card-renderer.js";
import { product } from "./product.js";

/** @typedef {import("./bindings/TenureDto.ts").TenureDto} TenureDto */
/** @typedef {import("./bindings/ChangeFile.ts").ChangeFile} ChangeFile */
/** @typedef {import("./bindings/FileDiff.ts").FileDiff} FileDiff */
/** @typedef {import("./bindings/Withdrawal.ts").Withdrawal} Withdrawal */

// Changes are already real; timestamp-only touches cannot prove that contents differ.
/** @type {Record<import("./bindings/ChangeKind.ts").ChangeKind, {glyph: string, verb: string}>} */
const KINDS = {
  created: { glyph: "+", verb: "Created" },
  modified: { glyph: "~", verb: "Modified" },
  touched: { glyph: "≈", verb: "Written to" },
  deleted: { glyph: "−", verb: "Deleted" },
  renamed: { glyph: "→", verb: "Renamed" },
};

const NOTHING_SHARED = "Nothing has changed yet.";
const ALL_READ_ONLY = "Every folder shared is read-only, so the assistant cannot change anything in them.";
const NOTHING_CHANGED = "Nothing has changed in this folder yet.";

/** @type {TenureDto[]} */
let tenures = [];

// Row keys, as `rowKey` spells them: shown rows do not replay arrival animations, open diffs stay open.
let shownRows = new Set();
/** @type {Set<string>} */
let expandedDiffs = new Set();

function touchedLegend() {
  return product.capabilities.diff_review
    ? "≈ means something wrote to the file without changing its size; where it is text, its diff says whether the contents differ."
    : "≈ means something wrote to the file without changing its size. " + product.name
      + " does not read your files, so it cannot tell you whether the contents differ.";
}

/** Why a changed file shows no rows of diff. @param {FileDiff} diff */
function undiffedSay(diff) {
  if (diff.diff === "text") return "No line of its text changed.";
  switch (diff.why) {
    case "binary":
      return "It is not text, so there is no diff to show.";
    case "too_large":
      return "It is too large to diff.";
    case "unkept":
      return "Not diffed: when sharing began, the folder held more text than " + product.name + " keeps for review.";
    case "overflow":
      return "Not diffed: the files listed before it changed more text than " + product.name + " reads for one report.";
    case "unreadable":
      return product.name + " could not read it, so there is no diff to show.";
    default: {
      /** @type {never} */
      const unhandled = diff.why;
      return unhandled;
    }
  }
}

export function resetReport() {
  tenures = [];
  shownRows = new Set();
  expandedDiffs = new Set();
  renderReport();
}

/** @param {TenureDto[]} next */
export function showFolders(next) {
  tenures = next;
  renderReport();
}

function showBanner(text) {
  const b = $("review-banner");
  b.textContent = text;
  b.classList.add("show");
}

/** @param {string} tag @param {string} cls @param {string} content */
function text(tag, cls, content) {
  const el = document.createElement(tag);
  el.className = cls;
  el.textContent = content;
  return el;
}

/** @param {string} cls @param {string} content */
const note = (cls, content) => text("p", cls, content);

// Disk names become text nodes, never markup.
/** @param {string[]} names */
function renderGap(names) {
  const gap = note("report-gap show", product.name + " could not read ");
  names.forEach((name, i) => {
    if (i > 0) gap.append(i === names.length - 1 ? " and " : ", ");
    const code = document.createElement("code");
    code.textContent = name;
    gap.append(code);
  });
  gap.append(" while looking at the folder, so anything in "
    + (names.length === 1 ? "it" : "them")
    + " is not shown here.");
  return gap;
}

function renderReport() {
  $("review-banner").classList.remove("show");
  const sections = accounted(tenures);
  const files = sections.flatMap((t) => t.account?.account === "kept" ? t.account.report.files : []);

  const empty = $("report-empty");
  empty.textContent = tenures.length ? ALL_READ_ONLY : NOTHING_SHARED;
  empty.style.display = sections.length ? "none" : "";

  const legend = $("report-legend");
  const anyTouched = files.some((f) => f.kind === "touched");
  legend.textContent = anyTouched ? touchedLegend() : "";
  legend.classList.toggle("show", anyTouched);

  const shown = shownRows;
  shownRows = new Set(sections.flatMap((t) =>
    t.account?.account === "kept" ? t.account.report.files.map((f) => rowKey(t, f)) : []));
  $("reports").replaceChildren(...sections.map((t) => renderSection(t, shown)));
}

/** @param {TenureDto} tenure @param {ChangeFile} file */
const rowKey = (tenure, file) => tenure.id + "/" + file.path;

/** Sections follow the tenures, which only ever grow, so none moves or vanishes.
 * @param {TenureDto} tenure @param {Set<string>} shown */
function renderSection(tenure, shown) {
  const section = document.createElement("section");
  section.className = "folder-report" + (tenure.withdrawn ? " gone" : "");
  const account = tenure.account;
  const files = account?.account === "kept" ? account.report.files : [];
  section.append(sectionHead(tenure, account?.account === "kept" ? files.length : null));
  if (tenure.withdrawn) section.append(note("report-note", tenure.withdrawn.say));
  if (account === null) {
    section.append(note("report-empty", NOTHING_CHANGED));
    return section;
  }
  // An unavailable account must never be displayed as no changes.
  if (account.account === "unavailable") {
    section.append(note("report-gap show", product.name
      + " could not look over this folder after the last message ("
      + account.why + "), so this list cannot say what has changed."));
    return section;
  }
  if (account.report.unreadable.length) section.append(renderGap(account.report.unreadable));
  if (files.length === 0) section.append(note("report-empty", NOTHING_CHANGED));

  // Group by folder but preserve original report indices for button requests.
  const rows = files.map((file, index) => ({ file, index }))
    .sort((a, b) => dirOf(a.file.path).localeCompare(dirOf(b.file.path))
      || baseOf(a.file.path).localeCompare(baseOf(b.file.path)));
  let group = null;
  let surface = section;
  for (const { file, index } of rows) {
    const dir = dirOf(file.path);
    if (dir !== group) {
      group = dir;
      surface = document.createElement("div");
      surface.className = "group-list";
      section.append(groupHeading(dir, tenure), surface);
    }
    surface.appendChild(renderCard(tenure, file, index, shown.has(rowKey(tenure, file))));
  }
  return section;
}

/** @param {TenureDto} tenure @param {number | null} count */
function sectionHead(tenure, count) {
  const head = document.createElement("div");
  head.className = "folder-head";
  const name = text("span", "folder-name", tenure.name);
  name.title = tenure.label;
  const state = text("span", "folder-state", tenure.withdrawn ? withdrawnState(tenure.withdrawn)
    : count === null ? ""
    : count === 1 ? "1 change" : count + " changes");
  head.append(name, state);
  return head;
}

/** The shell's `say` explains; the head only must not claim more than the proof.
 * @param {Withdrawal} withdrawn */
function withdrawnState(withdrawn) {
  switch (withdrawn.proof) {
    case "revoked":
    case "vacated":
      return "no longer shared";
    case "reachable":
      return "no longer shared, still reachable";
    default: {
      /** @type {never} */
      const unhandled = withdrawn;
      return unhandled;
    }
  }
}

const dirOf = (path) => path.slice(0, path.lastIndexOf("/") + 1);
const baseOf = (path) => path.slice(path.lastIndexOf("/") + 1);

/** @param {string} dir @param {TenureDto} tenure */
function groupHeading(dir, tenure) {
  const el = document.createElement("div");
  el.className = "group";
  el.textContent = dir || tenure.name + "/";
  el.title = dir || tenure.label;
  return el;
}

/** @param {TenureDto} tenure @param {ChangeFile} file @param {number} index @param {boolean} settled */
function renderRow(tenure, file, index, settled) {
  const k = KINDS[file.kind];
  const row = document.createElement(file.open ? "button" : "div");
  row.className = "card" + (file.kind === "touched" ? " touched" : "") + (settled ? " settled" : "")
    + (file.open ? " actionable" : "");
  row.title = file.kind === "renamed" && file.rename_from
    ? "Renamed " + file.rename_from + " to " + file.path
    : k.verb + " " + file.path;

  const glyph = document.createElement("span");
  glyph.className = "glyph " + file.kind;
  glyph.textContent = k.glyph;
  glyph.setAttribute("role", "img");
  glyph.setAttribute("aria-label", k.verb);

  row.append(glyph, nameCell(file));

  // The shell checks the file; the row names only its tenure, report index and shown name.
  if (file.open) {
    const label = file.open === "open" ? "Open" : "Show in folder";
    row.setAttribute("type", "button");
    row.title += "\n" + label;
    row.setAttribute("aria-label", label + " " + file.path + ", " + k.verb.toLowerCase());
    row.addEventListener("click", async () => {
      try { await openFile(tenure.id, index, file.path); }
      catch (err) { showBanner(String(err)); }
    });
  }
  return row;
}

// Only a product under diff review sends `diff`; without it the row is all there is.
/** @param {TenureDto} tenure @param {ChangeFile} file @param {number} index @param {boolean} settled */
function renderCard(tenure, file, index, settled) {
  const row = renderRow(tenure, file, index, settled);
  const diff = file.diff;
  if (diff === null) return row;

  const item = document.createElement("div");
  item.className = "card-item";
  const head = document.createElement("div");
  head.className = "card-row";
  head.append(row);
  item.append(head);
  if (diff.diff === "withheld" || diff.hunks.length === 0) {
    item.append(note("card-diff-note", undiffedSay(diff)));
    return item;
  }

  const key = rowKey(tenure, file);
  const { hunks, added, removed } = diff;
  const fullDiff = () => renderMarkCard([{ mark: "diff", path: file.path, hunks, added, removed }]);
  const diffPanel = document.createElement("div");
  diffPanel.className = "card-diff";
  const open = expandedDiffs.has(key);
  diffPanel.hidden = !open;
  if (open) diffPanel.appendChild(fullDiff());

  const toggle = actionButton(open ? "Hide diff" : "Diff", "btn-mini card-diff-toggle", () => {
    const next = diffPanel.hidden;
    diffPanel.hidden = !next;
    if (next) expandedDiffs.add(key);
    else expandedDiffs.delete(key);
    toggle.textContent = next ? "Hide diff" : "Diff";
    toggle.setAttribute("aria-expanded", String(next));
    if (next && !diffPanel.hasChildNodes()) diffPanel.appendChild(fullDiff());
  });
  toggle.setAttribute("aria-expanded", String(open));

  head.append(toggle);
  item.append(diffPanel);
  return item;
}

/** @param {ChangeFile} file */
function nameCell(file) {
  const cell = document.createElement("span");
  cell.className = "name";
  if (file.kind === "renamed" && file.rename_from) {
    const lead = document.createElement("span");
    lead.className = "lead";
    lead.textContent = baseOf(file.rename_from) + " → ";
    cell.appendChild(lead);
  }
  const base = document.createElement("span");
  base.className = "base";
  base.textContent = baseOf(file.path);
  cell.appendChild(base);
  return cell;
}
