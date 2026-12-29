/// <reference lib="deno.ns" />

import type { SharedFolderDto } from "../js/bindings/SharedFolderDto.ts";
import { chipNote, chips } from "../js/folders.js";

// conversations.js reaches the page through dom.js and core.js, which look elements up on load.
const element = () => ({
  open: false,
  heard: {} as Record<string, () => void>,
  addEventListener(type: string, call: () => void) {
    this.heard[type] = call;
  },
  setAttribute() {},
  append() {},
  contains: () => false,
  replaceChildren() {},
});
const asked: string[] = [];
const invoke = (command: string) => {
  asked.push(command);
  return Promise.resolve([]);
};
Object.assign(globalThis, {
  document: { getElementById: element, createElement: element },
  __TAURI__: { core: { invoke, convertFileSrc: () => "" }, event: {} },
});
const { heading, keepChoices, keyOf, when } = await import("../js/conversations.js");

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

const now = new Date(2026, 11, 25, 18, 0).getTime();
const at = (...date: [number, number, number, number?, number?]) =>
  when((now - new Date(...date).getTime()) / 1000, now, "en-GB");

Deno.test("a row says when it was last used", () => {
  equal(at(2026, 11, 25, 9, 5), "9:05");
  equal(at(2026, 11, 22, 23, 59), "Tuesday");
  equal(at(2026, 11, 19, 0, 1), "Saturday");
  equal(at(2026, 11, 18, 23, 0), "18 Dec");
  equal(at(2025, 0, 3), "3 Jan 2025");
});

Deno.test("a setting of one's own is one more choice, as written", () => {
  equal(keepChoices("7d").map(([value]) => value), ["5m", "1d", "7d", "never"]);
  equal(keepChoices("2d").at(-1), ["2d", "2d"]);
});

Deno.test("a folder being taken back says whether a job still reads it", () => {
  const folder: SharedFolderDto = { id: 0, name: "a", label: "/a", path: "/a", read_only: false, withdrawn: null };
  const [chip] = chips([folder], [{ request: 1, change: { change: "withdraw", folder: 0, survivors: "spare" }, label: "/a" }], []);
  equal(chipNote(chip, true), "readable until this job ends");
  equal(chipNote(chip, false), "stopping…");
  equal(chipNote(chips([folder], [], [])[0], true), null);
});

Deno.test("one name at two places is two conversations, and neither is one here", () => {
  equal(new Set(["a", keyOf("box", "a"), keyOf("attic", "a")]).size, 3);
});

Deno.test("a place is asked only when its heading is opened", () => {
  const details = heading("box") as unknown as ReturnType<typeof element>;
  details.heard.toggle();
  equal(asked, []);
  details.open = true;
  details.heard.toggle();
  equal(asked, ["list_elsewhere"]);
});
