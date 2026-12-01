import { initProduct } from "./product.js";
import { render } from "./projector.js";
import { initStartScreen } from "./start-screen.js";
import "./conversation.js";
import "./accounts.js";

await initProduct();
await initStartScreen();
render();
