/// <reference lib="deno.ns" />

import { answers, asked } from "./page.ts";
import { fileRow } from "../js/projector.js";
import {
  addAnswer,
  addCardBlock,
  addUserMessage,
  blocks,
  dialAddCall,
  dialAddEvent,
  dialAddHelpers,
  dialAddProcessCard,
  renderDialBlock,
  resetDocument,
  rewindTo,
} from "../js/chat-document.js";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

Deno.test("a rewind cuts from the prompt that opened its turn and returns that prompt verbatim", () => {
  resetDocument();
  addUserMessage("first", 1, []);
  addAnswer("one");
  addUserMessage("**second**\n\n- with `markdown`", 3, []);
  addUserMessage("steering joins turn 3", null, []);
  addAnswer("two");
  addUserMessage("third", 5, []);
  equal(rewindTo(3)?.text, "**second**\n\n- with `markdown`");
  equal(blocks.map((b) => b.kind), ["user", "assistant"]);
  equal(rewindTo(9), null);
  equal(blocks.length, 2);
});

Deno.test("a process card is drawn also where no dial is open", () => {
  resetDocument();
  dialAddProcessCard([{ mark: "first" }]);
  dialAddProcessCard([{ mark: "second" }]);
  equal(blocks.map((b) => b.kind), ["dial"]);
  equal(blocks[0].entries[0].cards, [[{ mark: "first" }], [{ mark: "second" }]]);
});

Deno.test("busy helpers are counted in the dial that shows them, though a card has closed it", () => {
  resetDocument();
  dialAddHelpers(1);
  addCardBlock([{ mark: "card" }]);
  dialAddHelpers(0);
  equal(blocks.map((b) => [b.kind, b.helpers]), [["dial", 0], ["card", undefined]]);
});

/** As much of an element as a dial or a file's row is built from. */
class Node {
  kids: Node[] = [];
  textContent = "";
  className = "";
  dataset = {};
  classList = { toggle() {} };
  disabled = false;
  click = () => {};
  replaceWith = (_: Node) => {};
  append(...kids: Node[]) {
    this.kids.push(...kids);
  }
  appendChild(kid: Node) {
    this.kids.push(kid);
  }
  setAttribute() {}
  addEventListener(_: string, call: () => void) {
    this.click = call;
  }
  get childElementCount() {
    return this.kids.length;
  }
  text(): string {
    return this.textContent + this.kids.map((k) => k.text()).join("");
  }
}

/** The body of the one dial at `rung`, a line for each entry. */
function body(rung: number) {
  const dial = blocks[0] as Extract<typeof blocks[number], { kind: "dial" }>;
  dial.rung = rung;
  const el = renderDialBlock(dial) as unknown as Node;
  return el.kids[1].kids.map((entry) => entry.text());
}

Deno.test("an event shows its head at one rung and the rest at the next, an urgent one always", () => {
  const document = globalThis.document;
  globalThis.document = { createElement: () => new Node() } as unknown as Document;
  const event = (verb: string, beneath: string, urgent: boolean) =>
    dialAddEvent({
      type: "event",
      sign: urgent ? "╳" : "↗",
      marks: [
        { mark: "text", spans: [{ role: urgent ? "bad" : "muted", text: verb }] },
        { mark: "text", spans: [{ text: beneath }] },
      ],
      hint: urgent ? "sign in" : null,
      urgent,
    });
  try {
    resetDocument();
    event("spawn", " audit", false);
    event("error", " refused", true);
    const urgent = "╳ error refused↳ sign in";
    equal(body(0), [urgent]);
    equal(body(1), ["↗ spawn", urgent]);
    equal(body(2), ["↗ spawn audit", urgent]);
    const tip = () => (renderDialBlock(blocks[0]) as unknown as Node).kids[0].kids[1].text();
    (blocks[0] as { rung: number }).rung = 0;
    equal(tip(), "↗ spawn");
    dialAddCall({ tool: "ral", cmd: "ls", summary: "Look" });
    event("errand", "", false);
    equal(tip(), "Look");
  } finally {
    globalThis.document = document;
  }
});

Deno.test("a file's name is shown as text, and Save says where it went or stays", async () => {
  const document = globalThis.document;
  globalThis.document = { createElement: () => new Node() } as unknown as Document;
  try {
    const name = "<img src=x onerror=alert(1)>.pdf";
    const row = () => (fileRow("run", name) as unknown as Node).kids[0];
    const saved = row(), failed = row();
    const [title, save] = saved.kids;
    equal(title.text(), name);
    let said = "";
    save.replaceWith = (by) => said = by.text();
    answers.save_file = "poster.pdf";
    const settled = () => new Promise((done) => setTimeout(done));
    save.click();
    equal(asked.at(-1), ["save_file", { run: "run", name }]);
    await settled();
    equal(said, "Saved in Downloads as poster.pdf");
    answers.save_file = Promise.reject("The disk is full.");
    failed.kids[1].click();
    await settled();
    equal([failed.kids[1].disabled, failed.kids[2].text()], [false, "The disk is full."]);
  } finally {
    globalThis.document = document;
  }
});
