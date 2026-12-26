/// <reference lib="deno.ns" />

import { chips, kept, notice, settle } from "../js/folders.js";
import type { Pending } from "../js/folders.js";
import type { TenureDto } from "../js/bindings/TenureDto.ts";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

function tenure(id: number, name: string, extra: Partial<TenureDto> = {}): TenureDto {
  return { id, name, label: `/home/u/${name}`, path: `/native/${name}`, read_only: false, withdrawn: null, ...extra };
}

const vacated = { proof: "vacated", say: "“Old” is no longer shared: no program in the machine holds it." } as const;

Deno.test("chips show shared folders, mark a waiting withdrawal, then additions in request order", () => {
  const tenures = [tenure(0, "Old", { withdrawn: vacated }), tenure(1, "Letters"), tenure(2, "Refs", { read_only: true })];
  const pending: Pending[] = [
    { request: 7, change: { change: "add", folder: { path: "/native/b", read_only: true } }, label: "/home/u/b" },
    { request: 5, change: { change: "withdraw", tenure: 1, survivors: "spare" }, label: "/home/u/Letters" },
    { request: 9, change: { change: "add", folder: { path: "/native/c", read_only: false } }, label: "/home/u/c" },
  ];
  const shown = chips(tenures, pending, []).map((c) =>
    c.kind === "shared" ? [c.tenure.name, c.leaving] : c.kind === "adding" ? [c.request, c.label, c.read_only] : [c.kind]);
  equal(shown, [["Letters", true], ["Refs", false], [7, "/home/u/b", true], [9, "/home/u/c", false]]);
});

Deno.test("until tenures are listed, the opening folders show, then any addition already asked for", () => {
  const folders = [
    { folder: { path: "/native/b", read_only: true }, label: "/home/u/b" },
    { folder: { path: "/native/a", read_only: false }, label: "/home/u/a" },
  ];
  const adding: Pending[] = [{ request: 1, change: { change: "add", folder: { path: "/native/c", read_only: false } }, label: "/home/u/c" }];
  const shown = (pending: Pending[]) =>
    chips([], pending, folders).map((c) => c.kind === "chosen" ? c.label : c.kind === "adding" ? c.request : c.kind);
  equal(shown([]), ["/home/u/b", "/home/u/a"]);
  equal(shown(adding), ["/home/u/b", "/home/u/a", 1]);
  equal(chips([tenure(0, "Letters")], [], folders).map((c) => c.kind), ["shared"]);
});

Deno.test("an outcome settles only its own request, and a busy one clears the waiting mark", () => {
  const tenures = [tenure(0, "Letters")];
  const pending: Pending[] = [
    { request: 1, change: { change: "withdraw", tenure: 0, survivors: "spare" }, label: "/home/u/Letters" },
    { request: 2, change: { change: "add", folder: { path: "/native/b", read_only: false } }, label: "/home/u/b" },
  ];
  const left = settle(pending, 1, "busy");
  equal(left.map((p) => p.request), [2]);
  equal(chips(tenures, left, []).map((c) => c.kind === "shared" && c.leaving), [false, false]);
  equal(settle(left, 3, "added"), left);
});

Deno.test("starting again keeps every folder still shared, with its access, and nothing else", () => {
  const tenures = [tenure(0, "Old", { withdrawn: vacated }), tenure(1, "Letters"), tenure(2, "Refs", { read_only: true })];
  equal(kept(tenures, []), [
    { folder: { path: "/native/Letters", read_only: false }, label: "/home/u/Letters" },
    { folder: { path: "/native/Refs", read_only: true }, label: "/home/u/Refs" },
  ]);
  equal(kept([tenure(0, "Old", { withdrawn: vacated })], []), []);
});

Deno.test("starting again never shares a folder whose withdrawal still waits", () => {
  const tenures = [tenure(0, "Letters"), tenure(1, "Refs", { read_only: true })];
  const pending: Pending[] = [
    { request: 3, change: { change: "withdraw", tenure: 0, survivors: "spare" }, label: "/home/u/Letters" },
    { request: 4, change: { change: "add", folder: { path: "/native/b", read_only: false } }, label: "/home/u/b" },
  ];
  equal(kept(tenures, pending), [{ folder: { path: "/native/Refs", read_only: true }, label: "/home/u/Refs" }]);
  equal(kept([tenures[0]], pending), []);
  equal(kept([tenures[0]], settle(pending, 3, "ended")), []);
  equal(kept([tenures[0]], settle(pending, 3, "refused")).length, 1);
});

Deno.test("a withdrawn folder the session can still read keeps a chip until it is shared again", () => {
  const reachable = { proof: "reachable", say: "“Old” is no longer shared, but this session can still read it." } as const;
  const gone = tenure(0, "Old", { withdrawn: reachable, read_only: true });
  equal(chips([gone, tenure(1, "Letters")], [], []).map((c) => c.kind), ["shared", "reachable"]);
  equal(chips([gone], [], []), [{ kind: "reachable", tenure: gone, say: reachable.say }]);
  equal(chips([gone, tenure(1, "Old")], [], []).map((c) => c.kind), ["shared"]);
  equal(chips([gone, tenure(1, "Old", { withdrawn: vacated })], [], []).map((c) => c.kind), ["reachable"]);
  equal(chips([gone, tenure(1, "Old", { withdrawn: reachable })], [], []).map((c) => c.kind === "reachable" && c.tenure.id), [1]);
});

Deno.test("a withdrawal is noted in the shell's words, never stronger", () => {
  const tenures = [tenure(0, "Old", { withdrawn: vacated }), tenure(1, "Refs", { read_only: true })];
  equal(notice({ outcome: "withdrawn", tenure: 0 }, tenures), vacated.say);
  equal(notice({ outcome: "added", tenure: 1 }, tenures), "Now sharing “Refs”, read-only.");
  equal(notice({ outcome: "withdrawn", tenure: 1 }, tenures), null);
  const reachable = { proof: "reachable", say: "“Old” is no longer shared, but this session can still read it." } as const;
  equal(notice({ outcome: "withdrawn", tenure: 0 }, [tenure(0, "Old", { withdrawn: reachable })]), reachable.say);
});
