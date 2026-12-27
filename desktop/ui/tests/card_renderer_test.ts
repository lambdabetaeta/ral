/// <reference lib="deno.ns" />

import { renderMarkCard } from "../js/card-renderer.js";

/** What a card needs of the page: elements with children, a class, text and a style. */
class Drawn {
  children: Drawn[] = [];
  style: Record<string, string> = {};
  className = "";
  textContent = "";
  classList = { add() {} };
  append(...more: Drawn[]) {
    this.children.push(...more);
  }
  appendChild(one: Drawn) {
    this.children.push(one);
  }
  of(name: string): Drawn[] {
    const below = this.children.flatMap((child) => child.of(name));
    return this.className === name ? [this, ...below] : below;
  }
}
Object.assign(globalThis, { document: { createElement: () => new Drawn() } });

Deno.test("a bar of nothing is bounded and empty, and one with no bound is neither", () => {
  for (const [max, width, text] of [[0, "0%", "3/0"], [4, "75%", "3/4"], [null, "6.25%", "3"]] as const) {
    const measure = { mark: "measure", label: "done", readout: { value: 3, max, unit: null } };
    const card = renderMarkCard([measure] as never) as unknown as Drawn;
    const drawn = [card.of("meter-fill")[0].style.width, card.of("measure-readout")[0].textContent];
    if (`${drawn}` !== `${[width, text]}`) throw new Error(`of ${max}: ${drawn}`);
  }
});
