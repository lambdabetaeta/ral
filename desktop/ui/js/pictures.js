// The strip of pictures above the message box.

import { $, actionButton } from "./dom.js";

/** As the shell made it to fit.
 * @typedef {{ format: string, width: number, height: number, data: string }} Picture */
/** @typedef {{ text: string, pictures?: Picture[] }} UserMessage */

/** @param {Picture} picture @param {string} alt */
export function image({ format, data }, alt) {
  const img = document.createElement("img");
  img.src = `data:image/${format};base64,${data}`;
  img.alt = alt;
  return img;
}

/**
 * Draws the strip. `remove` must redraw it before it returns, for the focus goes to a new button.
 * @param {Picture[]} pictures @param {(index: number) => void} remove
 */
export function renderPictures(pictures, remove) {
  const strip = $("pictures");
  strip.hidden = pictures.length === 0;
  strip.replaceChildren(...pictures.map((picture, index) => {
    const cross = actionButton("×", "chip-stop", () => {
      remove(index);
      const left = strip.querySelectorAll("button");
      (left[Math.min(index, left.length - 1)] ?? $("message")).focus();
    });
    cross.setAttribute("aria-label", `Remove picture ${index + 1}`);
    const item = document.createElement("li");
    item.append(image(picture, `Picture ${index + 1} of ${pictures.length}`), cross);
    return item;
  }));
}
