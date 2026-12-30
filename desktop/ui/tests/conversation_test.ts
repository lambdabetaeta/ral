/// <reference lib="deno.ns" />

import { $, answers, asked, say } from "./page.ts";
import { groups } from "../js/chat-document.js";
import { enterDraft, forget, newConversation, openRow } from "../js/conversation.js";
import { loadModelMenu } from "../js/model-menu.js";
import { loadProduct } from "../js/product.js";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

answers.bootstrap = { profiles: [], places: [], vm_unavailable: null, capabilities: { runtime_choice: true } };
const models = { state: "listed", choices: [{ name: "m", reasoning: false, sees: true }, { name: "blind", reasoning: false, sees: false }] };
answers.list_models = { providers: [{ account: "a", label: "A", models }, { account: "b", label: "B", models }], efforts: ["high"], default_effort: "high" };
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
  say({ attempt: left, update: { type: "back", messages: [{ text: "first words" }], why: null } });
  equal(box(), "");
  newConversation();
  equal(box(), "first words");
});

Deno.test("words that came back in doubt while their conversation was put away are still so when it is open", async () => {
  const row = { run: "a", options, open: true };
  openRow(row, "box");
  const left = await attempt("open_conversation");
  newConversation();
  say({ attempt: left, update: { type: "back", messages: [{ text: "sent" }], why: "in doubt" } });
  openRow(row, "box");
  equal(box(), "sent");
  const opening = { account: "a", model: "m", effort: null, via: null };
  say({ attempt: await attempt("open_conversation"), update: { type: "opening", opening, run: "/there/a" } });
  equal(groups().at(-1)?.[0].text, "in doubt");
});

const opening = { account: "a", model: "m", effort: null, via: null };
const field = () => $("message") as { value: string; heard: Record<string, (e: unknown) => void> };
const send = () => $("send") as { disabled: boolean; heard: { click: () => void } };
const note = () => $("composer-note").textContent;
const tick = () => new Promise((done) => setTimeout(done));

/** Pastes `files` in the box. */
function paste(files: unknown[], words = "") {
  field().heard.paste({ clipboardData: { getData: () => words, files }, preventDefault() {} });
}
const file = { size: 1, arrayBuffer: () => Promise.resolve(new ArrayBuffer(1)) };
const picture = (data: string) => ({ format: "png", width: 32, height: 32, data });

/** Opens a conversation of its own, and gives its attempt. */
async function fresh(run: string, model = "m") {
  openRow({ run, options, open: true });
  const id = await attempt("open_conversation");
  say({ attempt: id, update: { type: "opening", opening: { ...opening, model }, run } });
  return id;
}

/** What a Send of the box says. */
async function sent() {
  send().heard.click();
  await attempt("send_message");
  return asked.at(-1)![1].message;
}

Deno.test("words go before a picture of them; a fifth picture, a blind model and one under way grey Send", async () => {
  const id = await fresh("/p1", "blind");
  asked.length = 0;
  paste([file], "a cell");
  equal(asked, []);
  answers.fit_picture = picture("one");
  paste([file]);
  equal([note(), send().disabled], ["Preparing the picture…", true]);
  await tick();
  equal([note(), send().disabled], ["blind cannot see pictures: begin a new conversation with another model, or remove the picture.", true]);
  say({ attempt: id, update: { type: "model_changed", opening } });
  equal([note(), send().disabled], ["", false]);
  paste([file, file, file, file]);
  await tick();
  equal([note(), send().disabled], ["At most 4 pictures go with a message: remove 1.", true]);
  say({ attempt: id, update: { type: "back", messages: [{ text: "back", pictures: [picture("back")] }], why: null } });
  equal([box(), note()], ["back", "At most 4 pictures go with a message: remove 2."]);
});

Deno.test("what is prepared late goes to the box it was pasted in, also when the draft got its key", async () => {
  newConversation();
  enterDraft(options, [], null);
  field().value = "begin";
  await sent();
  const id = asked.at(-1)![1].attempt;
  const done: ((made: unknown) => void)[] = [];
  answers.fit_picture = { then: (made: (made: unknown) => void) => done.push(made) };
  paste([file, file]);
  await tick();
  say({ attempt: id, update: { type: "opening", opening, run: "/p3" } });
  equal(note(), "Preparing the picture…");
  openRow({ run: "/p4", options, open: true });
  equal(note(), "");
  done[0](picture("first"));
  await tick();
  done[1](picture("second"));
  await tick();
  equal([box(), note()], ["", ""]);
  await fresh("/p3");
  equal(await sent(), { text: "", pictures: [picture("first"), picture("second")] });
});

Deno.test("a draft that failed is back with its pictures, and a removed conversation's box is gone", async () => {
  newConversation();
  enterDraft(options, [], null);
  answers.fit_picture = picture("kept");
  paste([file]);
  await tick();
  field().value = "look";
  const message = { text: "look", pictures: [picture("kept")] };
  equal(await sent(), message);
  say({ attempt: asked.at(-1)![1].attempt, update: { type: "back", messages: [message], why: "it did not start" } });
  equal(await sent(), message);
  await fresh("/p5");
  field().value = "unsent";
  newConversation();
  forget("/p5");
  await tick();
  await fresh("/p5");
  equal(box(), "");
});

Deno.test("the Enter that ends a composition sends nothing", () => {
  newConversation();
  field().value = "half";
  const enter = { key: "Enter", preventDefault() {} };
  const sent = asked.length;
  field().heard.keydown({ ...enter, isComposing: true });
  field().heard.keydown({ ...enter, keyCode: 229 });
  equal([field().value, asked.length], ["half", sent]);
});

Deno.test("whether to stop the commands is asked in the transcript, and only its button answers", async () => {
  openRow({ run: "shared", options, open: true });
  const here = await attempt("open_conversation");
  say({ attempt: here, update: { type: "opening", opening, run: "shared" } });
  const folder = { id: 0, name: "docs", label: "/docs", path: "/docs", read_only: false, withdrawn: null };
  say({ attempt: here, update: { type: "folders", folders: [folder] } });
  const outcome = { outcome: "busy", folder: 0, message: "in use" };
  say({ attempt: here, update: { type: "folder_changed", request: 1, outcome } });
  const { text, act } = groups().at(-1)![0];
  equal([text, act!.label, asked.at(-1)![0]], ["in use", "Stop every command", "list_conversations"]);
  act!.run();
  equal(asked.at(-1)![1].change, { change: "withdraw", folder: 0, survivors: "stop" });
});
