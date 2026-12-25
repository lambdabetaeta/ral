/// <reference lib="deno.ns" />

import {
  addAnswer,
  addCardBlock,
  blocks,
  resetDocument,
  setUnfinished,
} from "../js/chat-document.js";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

/** Each block's prose, and whether it may still grow; a card has none. */
const prose = () => blocks.map((b) => b.kind === "assistant" ? [b.text, b.open] : b.kind);

Deno.test("unfinished text grows and is replaced, counting UTF-16 units", () => {
  resetDocument();
  setUnfinished(0, "a \u{1F600}");
  setUnfinished(4, " b");
  equal(prose(), [["a \u{1F600} b", true]]);
  setUnfinished(1, "nother");
  equal(prose(), [["another", true]]);
});

Deno.test("an answer takes the place of the unfinished one, and the next has a bubble of its own", () => {
  resetDocument();
  setUnfinished(0, "one\ntw");
  addAnswer("one\ntwo");
  equal(prose(), [["one\ntwo", false]]);
  setUnfinished(0, "");
  setUnfinished(0, "three");
  equal(prose(), [["one\ntwo", false], ["three", true]]);
});

Deno.test("a card leaves no unfinished text behind, which is then said again", () => {
  resetDocument();
  setUnfinished(0, "half");
  addCardBlock(["mark"]);
  equal(prose(), ["card"]);
  setUnfinished(4, "");
  equal(prose(), ["card", ["half", true]]);
  setUnfinished(4, " a line");
  equal(prose(), ["card", ["half a line", true]]);
});

Deno.test("unfinished whitespace opens no bubble, and a cleared bubble goes", () => {
  resetDocument();
  setUnfinished(0, "  ");
  equal(prose(), []);
  setUnfinished(2, "x");
  equal(prose(), [["  x", true]]);
  setUnfinished(0, "");
  equal(prose(), []);
  addAnswer("    y");
  equal(prose(), [["    y", false]]);
});
