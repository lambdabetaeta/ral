import { $, show, showError } from "./dom.js";
import { loadModelMenu } from "./model-menu.js";
import { loadProduct, product } from "./product.js";
import { render } from "./projector.js";
import { enterDraft } from "./conversation.js";
import { initSplash, showSplash } from "./splash.js";
import { initWelcome } from "./welcome.js";
import "./accounts.js";

const failure = await loadProduct().then(() => null, (err) => String(err));
if (failure === null) {
  document.title = product.name;
  document.documentElement.dataset.product = product.product;
  initWelcome();
  // No sign-in can repair the startup credential scrub failure.
  const menuFailure = await loadModelMenu();
  if (menuFailure !== null) showError("welcome-error", menuFailure);
  if (product.capabilities.runtime_choice) {
    initSplash();
    showSplash([], null);
  } else {
    enterDraft({ runtime: product.default_runtime, profile: null }, [], null);
  }
  render();
} else {
  $("failed-why").textContent = "The app did not tell this window what it is (" + failure
    + "), so the window has nothing to offer. Quit and open the app again; if this keeps happening, report this message.";
  show("failed");
}
