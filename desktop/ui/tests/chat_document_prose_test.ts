/// <reference lib="deno.ns" />

import { addToken, blocks, endStep, resetDocument } from "../js/chat-document.js";

Deno.test("prose keeps its leading whitespace, and a step's unfollowed whitespace is dropped", () => {
  resetDocument();
  addToken("\n");
  endStep();
  addToken("    ");
  addToken("example\n");
  const raws = blocks.map((b) => b.raw);
  if (JSON.stringify(raws) !== JSON.stringify(["    example\n"])) {
    throw new Error(`expected the indented code block verbatim; got ${JSON.stringify(raws)}`);
  }
});
