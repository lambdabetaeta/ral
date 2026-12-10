import { $, show } from "./dom.js";
import { enterDraft } from "./conversation.js";
import { product, runtimeNames } from "./product.js";

/** @typedef {import("./bindings/Choice.ts").Choice} Choice */
/** @typedef {import("./bindings/Profile.ts").Profile} Profile */
/** @typedef {import("./bindings/RuntimeMode.ts").RuntimeMode} RuntimeMode */
/** @typedef {import("./folders.js").Drafted} Drafted */

/** @type {{ runtime: RuntimeMode, note: string }[]} */
const RUNTIMES = [
  { runtime: "vm", note: "An isolated Linux machine; your folders are shared into it." },
  { runtime: "host", note: "Runs here, held to the capability profile." },
];

const profileSelect = /** @type {HTMLSelectElement} */ ($("splash-profile"));

/** @returns {Profile | null} */
const chosenProfile = () => product.profiles.find((p) => p.id === profileSelect.value) ?? null;

/** @param {string} className @param {string} text */
function span(className, text) {
  const el = document.createElement("span");
  el.className = className;
  el.textContent = text;
  return el;
}

/** The shell falls `default_runtime` back to the host when the VM cannot run, so the accented card is enabled.
 * @param {(typeof RUNTIMES)[number]} spec @param {(runtime: RuntimeMode) => void} enter */
function card({ runtime, note }, enter) {
  const unavailable = runtime === "vm" ? product.vm_unavailable : null;
  const el = document.createElement("button");
  el.type = "button";
  el.className = runtime === product.default_runtime ? "runtime-card default" : "runtime-card";
  // Not `disabled`: the card stays focusable, so the reason it states can be reached.
  if (unavailable !== null) el.setAttribute("aria-disabled", "true");
  el.append(span("runtime-name", runtimeNames[runtime]), span("runtime-note", unavailable ?? note));
  el.addEventListener("click", () => {
    if (unavailable === null) enter(runtime);
  });
  return el;
}

function renderSummary() {
  const summary = $("splash-profile-summary");
  summary.textContent = chosenProfile()?.summary ?? "";
  summary.classList.toggle("show", Boolean(summary.textContent));
}

profileSelect.addEventListener("change", renderSummary);

/** Fills what no visit changes. The profile select then keeps its choice between visits. */
export function initSplash() {
  $("splash-banner").setAttribute("aria-label", product.name);
  $("splash-title").textContent = `Where should ${product.name} work?`;
  profileSelect.replaceChildren(...product.profiles.map(({ id, label }) => new Option(label, id)));
  $("splash-profile-field").hidden = product.profiles.length === 0;
  renderSummary();
}

/** Offers the runtimes and the profile; either runtime enters a draft that carries `folders` and `choice`.
 * @param {Drafted[]} folders @param {Choice | null} choice */
export function showSplash(folders, choice) {
  $("splash-runtimes").replaceChildren(...RUNTIMES.map((spec) =>
    card(spec, (runtime) => enterDraft({ runtime, profile: chosenProfile()?.id ?? null }, folders, choice))));
  show("splash");
}
