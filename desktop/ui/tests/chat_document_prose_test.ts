/// <reference lib="deno.ns" />

import {
  addCardBlock,
  addToken,
  blocks,
  endStep,
  resetDocument,
  setUnfinished,
} from "../js/chat-document.js";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

/** Each block's recorded and unfinished prose; a card has neither. */
const prose = () => blocks.map((b) => b.kind === "assistant" ? [b.raw, b.tail] : b.kind);

Deno.test("unfinished text grows and is replaced, counting UTF-16 units", () => {
  resetDocument();
  setUnfinished(0, "a \u{1F600}");
  setUnfinished(4, " b");
  equal(prose(), [["", "a \u{1F600} b"]]);
  setUnfinished(1, "nother");
  equal(prose(), [["", "another"]]);
});

Deno.test("a token takes over the unfinished text, which is not seen twice", () => {
  resetDocument();
  setUnfinished(0, "one\ntw");
  addToken("one\n");
  equal(prose(), [["one\n", ""]]);
  setUnfinished(0, "two");
  equal(prose(), [["one\n", "two"]]);
});

Deno.test("unfinished text is never settled: a boundary or a card leaves none behind", () => {
  resetDocument();
  addToken("done\n");
  setUnfinished(0, "half");
  endStep();
  equal(prose(), [["done\n", ""]]);

  resetDocument();
  setUnfinished(0, "half");
  addCardBlock(["mark"]);
  equal(prose(), ["card"]);
  setUnfinished(4, "");
  equal(prose(), ["card", ["", "half"]]);
  setUnfinished(4, " a line");
  equal(prose(), ["card", ["", "half a line"]]);
});

Deno.test("unfinished whitespace opens no bubble, and a cleared bubble goes", () => {
  resetDocument();
  setUnfinished(0, "  ");
  equal(prose(), []);
  setUnfinished(2, "x");
  equal(prose(), [["", "  x"]]);
  setUnfinished(0, "");
  equal(prose(), []);
  addToken("    y");
  equal(prose(), [["    y", ""]]);
});
