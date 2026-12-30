/// <reference lib="deno.ns" />

import { answers, asked } from "./page.ts";
import { fileRow, renderGroup } from "../js/projector.js";
import { addSystemMessage, groups, resetDocument, rotateRung, setBlocks, setLive } from "../js/chat-document.js";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

type PageBlock = Parameters<typeof setBlocks>[1][number][1];
type Entry = Extract<PageBlock, { kind: "step" }>["entries"][number];

const entry = (verb: string, more: Partial<Entry> = {}): Entry =>
  ({ head: [{ text: verb }], script: null, beneath: [], urgent: false, ...more });
const step = (verb: string, keep = 0): PageBlock => ({ kind: "step", keep, entries: [entry(verb)] });
const card: PageBlock = { kind: "card", marks: [] };

/** Each element's kinds. */
const kinds = () => groups().map((group) => group.map((b) => b.kind).join(" "));

/** The lines in the body of the first dial at `rung`. */
function body(rung: number) {
  const document = globalThis.document;
  globalThis.document = { createElement: () => new Node() } as unknown as Document;
  try {
    groups()[0][0].rung = rung;
    const el = renderGroup(groups()[0]) as unknown as Node;
    return el.kids[1].kids.map((line) => line.text());
  } finally {
    globalThis.document = document;
  }
}

Deno.test("steps in a row are one dial which stays open as it grows, and a cut takes the window's words along", () => {
  resetDocument();
  setBlocks(0, [[0, step("read")]]);
  rotateRung(groups()[0][0]);
  setBlocks(1, [[1, step("grep")]]);
  setBlocks(2, [[1, step("edit", 1)]]);
  equal([kinds(), groups()[0][0].rung, body(1)], [["step step"], 1, ["read", "grep", "edit"]]);
  addSystemMessage("lost");
  equal(kinds(), ["step step", "system"]);
  setBlocks(1, []);
  equal(kinds(), ["step"]);
});

Deno.test("a cost stands in the last dial since the prompt, or with what comes, and opens none", () => {
  resetDocument();
  const cost: PageBlock = { kind: "cost", text: "1 in" };
  setBlocks(0, [[0, card], [1, cost], [2, { kind: "step", keep: 0, entries: [] }]]);
  equal(kinds(), ["card"]);
  setBlocks(2, [[2, step("read")], [3, cost], [4, step("grep")]]);
  equal(kinds(), ["card", "step cost cost step"]);
  setBlocks(0, [[0, step("read")]]);
  addSystemMessage("no picture");
  setBlocks(1, [[1, cost]]);
  equal([body(1), body(2)], [["read"], ["read", "1 in"]]);
  setBlocks(1, [[1, { kind: "prompt", text: "next", turn: 2 }], [2, cost], [3, { kind: "answer", text: "done" }]]);
  equal(kinds(), ["step", "system", "prompt", "answer cost"]);
});

Deno.test("an unfinished answer is hidden by no block, and its bubble is the answer's", () => {
  resetDocument();
  const say = (more: boolean, text: string) => setLive({ state: "awaiting_model", helpers: 0, more, text });
  say(false, "one");
  const [[bubble]] = groups();
  setBlocks(0, [[0, card]]);
  say(true, " two");
  setLive(null);
  equal([kinds(), bubble.text, bubble.open], [["card", "answer"], "one two", false]);
  setBlocks(1, [[1, { kind: "answer", text: "one two three" }]]);
  equal([kinds(), groups()[1][0] === bubble], [["card", "answer"], true]);
});

Deno.test("an entry shows its head at one rung and the rest at the next, an urgent one always", () => {
  resetDocument();
  const beneath = (text: string): Entry["beneath"] => [{ mark: "text", spans: [{ text }] }];
  const entries = [
    entry("Look", { script: "ls", beneath: beneath(" a.txt") }),
    entry("error", { beneath: beneath(" refused"), urgent: true }),
  ];
  setBlocks(0, [[0, { kind: "step", keep: 0, entries }]]);
  equal([body(0), body(1), body(2)], [
    ["error refused"],
    ["Look", "error refused"],
    ["Lookls a.txt", "error refused"],
  ]);
});

/** As much of an element as a dial or a file's row is built from. */
class Node {
  kids: Node[] = [];
  textContent = "";
  className = "";
  dataset = {};
  classList = { add() {}, toggle() {} };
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
  replaceChildren() {}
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
