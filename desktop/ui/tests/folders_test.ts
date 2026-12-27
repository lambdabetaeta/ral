/// <reference lib="deno.ns" />

import { chips, notice, settle } from "../js/folders.js";
import type { Pending } from "../js/folders.js";
import type { SharedFolderDto } from "../js/bindings/SharedFolderDto.ts";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

function folder(id: number, name: string, extra: Partial<SharedFolderDto> = {}): SharedFolderDto {
  return { id, name, label: `/home/u/${name}`, path: `/native/${name}`, read_only: false, withdrawn: null, ...extra };
}

const vacated = { proof: "vacated", say: "“Old” is no longer shared: no program in the machine holds it." } as const;

Deno.test("chips show shared folders, mark a waiting withdrawal, then additions in request order", () => {
  const folders = [folder(0, "Old", { withdrawn: vacated }), folder(1, "Letters"), folder(2, "Refs", { read_only: true })];
  const pending: Pending[] = [
    { request: 7, change: { change: "add", folder: { path: "/native/b", read_only: true } }, label: "/home/u/b" },
    { request: 5, change: { change: "withdraw", folder: 1, survivors: "spare" }, label: "/home/u/Letters" },
    { request: 9, change: { change: "add", folder: { path: "/native/c", read_only: false } }, label: "/home/u/c" },
  ];
  const shown = chips(folders, pending, []).map((c) =>
    c.kind === "shared" ? [c.folder.name, c.leaving] : c.kind === "adding" ? [c.request, c.label, c.read_only] : [c.kind]);
  equal(shown, [["Letters", true], ["Refs", false], [7, "/home/u/b", true], [9, "/home/u/c", false]]);
});

Deno.test("until folders are listed, the opening folders show, then any addition already asked for", () => {
  const folders = [
    { folder: { path: "/native/b", read_only: true }, label: "/home/u/b" },
    { folder: { path: "/native/a", read_only: false }, label: "/home/u/a" },
  ];
  const adding: Pending[] = [{ request: 1, change: { change: "add", folder: { path: "/native/c", read_only: false } }, label: "/home/u/c" }];
  const shown = (pending: Pending[]) =>
    chips([], pending, folders).map((c) => c.kind === "chosen" ? c.label : c.kind === "adding" ? c.request : c.kind);
  equal(shown([]), ["/home/u/b", "/home/u/a"]);
  equal(shown(adding), ["/home/u/b", "/home/u/a", 1]);
  equal(chips([folder(0, "Letters")], [], folders).map((c) => c.kind), ["shared"]);
});

Deno.test("an outcome settles only its own request, and a busy one clears the waiting mark", () => {
  const folders = [folder(0, "Letters")];
  const pending: Pending[] = [
    { request: 1, change: { change: "withdraw", folder: 0, survivors: "spare" }, label: "/home/u/Letters" },
    { request: 2, change: { change: "add", folder: { path: "/native/b", read_only: false } }, label: "/home/u/b" },
  ];
  const left = settle(pending, 1);
  equal(left.map((p) => p.request), [2]);
  equal(chips(folders, left, []).map((c) => c.kind === "shared" && c.leaving), [false, false]);
  equal(settle(left, 3), left);
});

Deno.test("a withdrawn folder the session can still read keeps a chip until it is shared again", () => {
  const reachable = { proof: "reachable", say: "“Old” is no longer shared, but this session can still read it." } as const;
  const gone = folder(0, "Old", { withdrawn: reachable, read_only: true });
  equal(chips([gone, folder(1, "Letters")], [], []).map((c) => c.kind), ["shared", "reachable"]);
  equal(chips([gone], [], []), [{ kind: "reachable", folder: gone, say: reachable.say }]);
  equal(chips([gone, folder(1, "Old")], [], []).map((c) => c.kind), ["shared"]);
  equal(chips([gone, folder(1, "Old", { withdrawn: vacated })], [], []).map((c) => c.kind), ["reachable"]);
  equal(chips([gone, folder(1, "Old", { withdrawn: reachable })], [], []).map((c) => c.kind === "reachable" && c.folder.id), [1]);
});

Deno.test("a withdrawal is noted in the shell's words, never stronger", () => {
  const folders = [folder(0, "Old", { withdrawn: vacated }), folder(1, "Refs", { read_only: true })];
  equal(notice({ outcome: "withdrawn", folder: 0 }, folders), vacated.say);
  equal(notice({ outcome: "added", folder: 1 }, folders), "Now sharing “Refs”, read-only.");
  equal(notice({ outcome: "withdrawn", folder: 1 }, folders), null);
  const reachable = { proof: "reachable", say: "“Old” is no longer shared, but this session can still read it." } as const;
  equal(notice({ outcome: "withdrawn", folder: 0 }, [folder(0, "Old", { withdrawn: reachable })]), reachable.say);
});
