import { bootstrap } from "./ipc.js";

/** @typedef {import("./bindings/ProductBootstrap.ts").ProductBootstrap} ProductBootstrap */
/** @typedef {import("./bindings/RuntimeMode.ts").RuntimeMode} RuntimeMode */
/** @typedef {import("./bindings/StartOptions.ts").StartOptions} StartOptions */

/** How a runtime is worded wherever it is offered or reported.
 * @type {Record<RuntimeMode, string>} */
export const runtimeNames = { vm: "In a VM", host: "On this computer" };

/** The product this window serves; `loadProduct` assigns it before any screen shows.
 * @type {ProductBootstrap} */
export let product;

export async function loadProduct() {
  product = await bootstrap();
}

/** A product with no runtime but its machine starts no conversation where that cannot run. */
export const cannotStart = () => !product.capabilities.runtime_choice && product.vm_unavailable !== null;

/** Whether `options`' profile forces every shared folder read-only, by the shell's own flag.
 * @param {StartOptions} options */
export const readOnly = ({ profile }) => product.profiles.some((p) => p.id === profile && p.read_only);

/** Whether a folder marked read-only is held so under `options`: always in the machine, on the host by the profile's grant.
 * @param {StartOptions} options */
export const holdsReadOnly = ({ runtime, profile }) =>
  runtime === "vm" || !product.profiles.some((p) => p.id === profile && !p.holds_read_only);
