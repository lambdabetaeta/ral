import { $ } from "./dom.js";
import { flattenModelOptions, onModelMenu } from "./model-menu.js";
import { cannotStart, product } from "./product.js";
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

/** Why no model can be used, and whether signing in may mend it.
 * @param {ModelMenu | null} menu */
export function noModel(menu) {
  const providers = menu?.providers ?? [];
  const loading = providers.some((p) => p.models.state === "loading");
  return { why: emptyMenuNote(providers, loading), signIn: !loading };
}

/** Fills what no menu changes. A VM that cannot run is said on every draft, whatever the runtime shown. */
export function initWelcome() {
  $("welcome-banner").setAttribute("aria-label", product.name);
  $("welcome-tagline").textContent = product.tagline;
  const { vm_unavailable } = product;
  const reason = $("welcome-vm");
  reason.hidden = vm_unavailable === null;
  if (vm_unavailable !== null) {
    reason.textContent = cannotStart()
      ? `${product.name} cannot work without its virtual machine, so it cannot start a conversation. The reason: ${vm_unavailable}`
      : `Working on this computer, not in a VM: ${vm_unavailable}`;
  }
  $("welcome-line").hidden = cannotStart();
}

/** With models the welcome says what to do; without, why not and how to sign in.
 * @param {ModelMenu | null} menu */
function renderWelcome(menu) {
  const nothing = flattenModelOptions(menu).length === 0;
  const { why, signIn } = noModel(menu);
  $("welcome-line").textContent = nothing
    ? why
    : "Choose an AI model, and say what you'd like done. Add a folder if it needs your files.";
  $("welcome-sign-in").hidden = cannotStart() || !nothing || !signIn;
}

onModelMenu(renderWelcome);
$("welcome-sign-in").addEventListener("click", openAccounts);
