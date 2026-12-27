/// <reference lib="deno.ns" />

import {
  addAnswer,
  addUserMessage,
  blocks,
  dialAddCall,
  dialAddEvent,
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
  addUserMessage("first", 1);
  addAnswer("one");
  addUserMessage("**second**\n\n- with `markdown`", 3);
  addUserMessage("steering joins turn 3", null);
  addAnswer("two");
  addUserMessage("third", 5);
  equal(rewindTo(3), "**second**\n\n- with `markdown`");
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

/** As much of an element as a dial is built from. */
class Node {
  kids: Node[] = [];
  textContent = "";
  className = "";
  dataset = {};
  classList = { toggle() {} };
  append(...kids: Node[]) {
    this.kids.push(...kids);
  }
  appendChild(kid: Node) {
    this.kids.push(kid);
  }
  setAttribute() {}
  addEventListener() {}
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
