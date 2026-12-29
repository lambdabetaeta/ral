/// <reference lib="deno.ns" />

import { $, element } from "./page.ts";
import { renderPictures } from "../js/pictures.js";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) throw new Error(`got ${JSON.stringify(actual)}`);
}

Deno.test("after a removal the focus goes to the next picture's button, the last one's, or the box", () => {
  let focused: unknown = "nowhere";
  let buttons: ReturnType<typeof element>[] = [];
  Object.assign(document, {
    createElement(tag: string) {
      const made = element(), place = buttons.length;
      made.focus = () => focused = place;
      if (tag === "button") buttons.push(made);
      return made;
    },
  });
  $("message").focus = () => focused = "box";
  $("pictures").querySelectorAll = () => buttons;
  const draw = (count: number) => {
    buttons = [];
    renderPictures(Array(count).fill({ format: "png", width: 1, height: 1, data: "" }), () => draw(count - 1));
  };
  draw(3);
  const after = (index: number) => (buttons[index].heard.click(), focused);
  equal([focused, after(1), after(1), after(0)], ["nowhere", 1, 0, "box"]);
});
