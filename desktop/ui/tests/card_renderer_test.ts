/// <reference lib="deno.ns" />

import { renderMarkCard } from "../js/card-renderer.js";

/** An element with only what a card needs of the page. */
class FakeElement {
  children: FakeElement[] = [];
  style: Record<string, string> = {};
  className = "";
  textContent = "";
  classList = { add() {} };
  append(...more: FakeElement[]) {
    this.children.push(...more);
  }
  appendChild(one: FakeElement) {
    this.children.push(one);
  }
  of(name: string): FakeElement[] {
    const below = this.children.flatMap((child) => child.of(name));
    return this.className === name ? [this, ...below] : below;
  }
}
Object.assign(globalThis, { document: { createElement: () => new FakeElement() } });

Deno.test("a bar with no size is empty, and one with no max is logarithmic", () => {
  for (const [value, max, width, text] of [
    [3, 0, "0%", "3/0"],
    [3, 4, "75%", "3/4"],
    [3, null, "6.25%", "3"],
    [-3, null, "0%", "-3"],
  ] as const) {
    const measure = { mark: "measure", label: "done", readout: { value, max, unit: null } };
    const card = renderMarkCard([measure] as never) as unknown as FakeElement;
    const drawn = [card.of("meter-fill")[0].style.width, card.of("measure-readout")[0].textContent];
    if (`${drawn}` !== `${[width, text]}`) throw new Error(`${value} of ${max}: ${drawn}`);
  }
});
