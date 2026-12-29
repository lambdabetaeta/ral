import { $, show, showError } from "./dom.js";
import { loadModelMenu } from "./model-menu.js";
import { loadProduct, product } from "./product.js";
import { render } from "./projector.js";
import { endHeld, forget, freshDraft, holds, newConversation, openRow } from "./conversation.js";
import { initConversations } from "./conversations.js";
import { initSplash } from "./splash.js";
import { initWelcome } from "./welcome.js";

const failure = await loadProduct().then(() => null, (err) => String(err));
if (failure === null) {
  document.title = product.name;
  document.documentElement.dataset.product = product.product;
  initWelcome();
  // No sign-in can repair the startup credential scrub failure.
  const menuFailure = await loadModelMenu();
  if (menuFailure !== null) showError("welcome-error", menuFailure);
  if (product.capabilities.runtime_choice) initSplash();
  freshDraft([]);
  initConversations({ open: openRow, create: newConversation, holds, end: endHeld, forget });
  render();
} else {
  $("failed-why").textContent = "The app did not tell this window what it is (" + failure
    + "), so the window has nothing to offer. Quit and open the app again; if this keeps happening, report this message.";
  show("failed");
}
