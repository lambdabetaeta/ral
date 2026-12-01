import { $, show } from "./dom.js";
import { loadProduct } from "./product.js";
import { render } from "./projector.js";
import { initStartScreen } from "./start-screen.js";
import "./conversation.js";
import "./accounts.js";

const failure = await loadProduct().then(() => null, (err) => String(err));
if (failure === null) {
  await initStartScreen();
  render();
} else {
  $("failed-why").textContent = "The app did not tell this window what it is (" + failure
    + "), so the window has nothing to offer. Quit and open the app again; if this keeps happening, report this message.";
  show("failed");
}
