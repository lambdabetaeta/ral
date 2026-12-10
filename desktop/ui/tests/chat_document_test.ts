/// <reference lib="deno.ns" />

import { addUserMessage, blocks, openStreamingProse, resetDocument, rewindTo } from "../js/chat-document.js";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

Deno.test("a rewind cuts from the prompt that opened its turn and returns that prompt verbatim", () => {
  resetDocument();
  addUserMessage("first", 1);
  openStreamingProse("one");
  addUserMessage("**second**\n\n- with `markdown`", 3);
  addUserMessage("steering joins turn 3", null);
  openStreamingProse("two");
  addUserMessage("third", 5);
  equal(rewindTo(3), "**second**\n\n- with `markdown`");
  equal(blocks.map((b) => b.kind), ["user", "assistant"]);
  equal(rewindTo(9), null);
  equal(blocks.length, 2);
});
