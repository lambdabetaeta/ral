/// <reference lib="deno.ns" />

import { acceptsUpdate, advance } from "../js/attempt.js";
import type { Attempt } from "../js/attempt.js";

function equal(actual: unknown, expected: unknown) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${JSON.stringify(expected)}; got ${JSON.stringify(actual)}`);
  }
}

Deno.test("completion settles without a stop promise acknowledgement", () => {
  const busy: Attempt = { attempt: "a", phase: "ready", job: 1 };
  const done = advance(busy, { attempt: "a", type: "job_done", job: 1 });
  equal(done, { attempt: "a", phase: "ready", job: null });
  if (!done) throw new Error("completion was ignored");
  const next = advance(done, { attempt: "a", type: "job_began", job: 2 });
  equal(next, { attempt: "a", phase: "ready", job: 2 });
  if (!next) throw new Error("next job was ignored");
  equal(advance(next, { attempt: "a", type: "job_done", job: 1 }), null);
});

Deno.test("superseded and duplicate completions cannot settle current work", () => {
  const busy: Attempt = { attempt: "b", phase: "ready", job: 1 };
  equal(advance(busy, { attempt: "a", type: "job_done", job: 1 }), null);
  const done = advance(busy, { attempt: "b", type: "job_done", job: 1 });
  if (!done) throw new Error("completion was ignored");
  equal(advance(done, { attempt: "b", type: "job_done", job: 1 }), null);
  const ended: Attempt = { attempt: "b", phase: "ended" };
  equal(advance(ended, { attempt: "b", type: "job_began", job: 2 }), null);
});

Deno.test("acceptance admits only a starting attempt", () => {
  const accepted = { attempt: "a", type: "accepted" } as const;
  equal(advance({ attempt: "a", phase: "starting" }, accepted), { attempt: "a", phase: "accepted", job: null });
  equal(advance({ attempt: "a", phase: "accepted", job: null }, accepted), null);
  equal(advance({ attempt: "a", phase: "ready", job: null }, accepted), null);
  equal(advance({ attempt: "b", phase: "starting" }, accepted), null);
});

Deno.test("opening readies the attempt, keeping a job begun while accepted, and never reopens", () => {
  const opening = { attempt: "a", type: "opening" } as const;
  equal(advance({ attempt: "a", phase: "starting" }, opening), { attempt: "a", phase: "ready", job: null });
  equal(advance({ attempt: "a", phase: "accepted", job: null }, opening), { attempt: "a", phase: "ready", job: null });
  equal(advance({ attempt: "a", phase: "accepted", job: 3 }, opening), { attempt: "a", phase: "ready", job: 3 });
  equal(advance({ attempt: "a", phase: "ready", job: 3 }, opening), null);
  equal(advance({ attempt: "a", phase: "ended" }, opening), null);
});

Deno.test("a draft has no session: it accepts no update and no action moves it", () => {
  const draft: Attempt = { attempt: "", phase: "draft" };
  equal(acceptsUpdate(draft, ""), false);
  equal(acceptsUpdate(draft, "a"), false);
  for (const type of ["accepted", "opening", "ended"] as const) equal(advance(draft, { attempt: "", type }), null);
  for (const type of ["job_began", "job_done"] as const) equal(advance(draft, { attempt: "", type, job: 1 }), null);
});
