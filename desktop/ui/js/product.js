import { bootstrap } from "./ipc.js";

/** @typedef {import("./bindings/ProductBootstrap.ts").ProductBootstrap} ProductBootstrap */
/** @typedef {import("./bindings/StartOptions.ts").StartOptions} StartOptions */

/** The product this window serves; `loadProduct` assigns it before any screen shows.
 * @type {ProductBootstrap} */
export let product;

export async function loadProduct() {
  product = await bootstrap();
}

/** Whether `options`' profile forces every shared folder read-only, by the shell's own flag.
 * @param {StartOptions} options */
export const readOnly = ({ profile }) => product.profiles.some((p) => p.id === profile && p.read_only);
