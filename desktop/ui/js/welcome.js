import { $ } from "./dom.js";
import { flattenModelOptions, onModelMenu } from "./model-menu.js";
import { product } from "./product.js";
import { openAccounts } from "./accounts.js";

/** @typedef {import("./bindings/ModelMenu.ts").ModelMenu} ModelMenu */
/** @typedef {import("./bindings/ProviderChoice.ts").ProviderChoice} ProviderChoice */

/** @param {ProviderChoice[]} providers @param {boolean} loading */
function emptyMenuNote(providers, loading) {
  if (providers.length === 0) {
    return "No assistant account is set up on this computer yet. Sign in, or add an API key, to begin.";
  }
  if (loading) {
    return "Loading the models your accounts offer…";
  }
  const failures = providers.flatMap((p) => p.models.state === "failed" ? [p.label + ": " + p.models.reason] : []);
  return failures.length > 0
    ? "Could not list the models your accounts offer (" + failures.join("; ") + "). Check your connection, or sign in again."
    : "Your accounts list no models to work with. Sign in with another account, or add an API key.";
}

/** Fills what no menu changes. A product that cannot run its VM says so on every draft, whatever the runtime shown. */
export function initWelcome() {
  $("welcome-banner").setAttribute("aria-label", product.name);
  $("welcome-tagline").textContent = product.tagline;
  const { vm_unavailable } = product;
  const reason = $("welcome-vm");
  reason.hidden = vm_unavailable === null;
  if (vm_unavailable !== null) reason.textContent = `Working on this computer, not in a VM: ${vm_unavailable}`;
}

/** With models the welcome says what to do; without, why not and how to sign in.
 * @param {ModelMenu | null} menu */
function renderWelcome(menu) {
  const providers = menu?.providers ?? [];
  const nothing = flattenModelOptions(menu).length === 0;
  const loading = providers.some((p) => p.models.state === "loading");
  $("welcome-line").textContent = nothing
    ? emptyMenuNote(providers, loading)
    : "Add a folder, choose an AI model, and say what you'd like done.";
  $("welcome-sign-in").hidden = !nothing || loading;
}

onModelMenu(renderWelcome);
$("welcome-sign-in").addEventListener("click", openAccounts);
