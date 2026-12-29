/// <reference lib="deno.ns" />

import { $, answers, asked, say } from "./page.ts";
import { blocks } from "../js/chat-document.js";
import { enterDraft, newConversation, openRow } from "../js/conversation.js";
import { loadModelMenu } from "../js/model-menu.js";
import { loadProduct } from "../js/product.js";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

answers.bootstrap = { profiles: [], places: [], vm_unavailable: null, capabilities: { runtime_choice: true } };
const models = { state: "listed", choices: [{ name: "m", reasoning: false }] };
answers.list_models = { providers: [{ account: "a", label: "A", models }], efforts: ["high"], default_effort: "high" };
await loadProduct();
await loadModelMenu();

const options = { runtime: "host", profile: null } as const;
const box = () => $("message").value;

/** The attempt that `command` was last asked for, once it is. */
async function attempt(command: string): Promise<string> {
  while (asked.at(-1)?.[0] !== command) await new Promise((done) => setTimeout(done));
  return asked.at(-1)![1].attempt;
}

Deno.test("words of a conversation that never opened come back to the draft's box, not to another's", async () => {
  enterDraft(options, [], null);
  $("message").value = "first words";
  $("send").heard.click();
  const left = await attempt("send_message");
  openRow({ run: "/another", options, open: true });
  say({ attempt: left, update: { type: "back", texts: ["first words"], why: null } });
  equal(box(), "");
  newConversation();
  equal(box(), "first words");
});

Deno.test("words that came back in doubt while their conversation was put away are still so when it is open", async () => {
  const row = { run: "a", options, open: true };
  openRow(row, "box");
  const left = await attempt("open_conversation");
  newConversation();
  say({ attempt: left, update: { type: "back", texts: ["sent"], why: "in doubt" } });
  openRow(row, "box");
  equal(box(), "sent");
  const opening = { account: "a", model: "m", effort: null, via: null };
  say({ attempt: await attempt("open_conversation"), update: { type: "opening", opening, run: "/there/a" } });
  equal(blocks.at(-1)?.text, "in doubt");
});
