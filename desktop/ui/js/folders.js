/** @typedef {import("./bindings/TenureDto.ts").TenureDto} TenureDto */
/** @typedef {import("./bindings/ChosenFolder.ts").ChosenFolder} ChosenFolder */
/** @typedef {import("./bindings/FolderChange.ts").FolderChange} FolderChange */
/** @typedef {import("./bindings/FolderOutcome.ts").FolderOutcome} FolderOutcome */
/** @typedef {import("./bindings/RequestId.ts").RequestId} RequestId */
/** A change sent and not yet answered; `label` is the host folder as the user knows it. */
/** @typedef {{ request: RequestId, change: FolderChange, label: string }} Pending */
/** A folder picked before any session shares it; `label` is the host folder as the user knows it. */
/** @typedef {{ folder: ChosenFolder, label: string }} Drafted */
/** @typedef {{ kind: "shared", tenure: TenureDto, leaving: boolean } | { kind: "adding", request: RequestId, label: string, read_only: boolean } | { kind: "chosen", folder: ChosenFolder, label: string } | { kind: "reachable", tenure: TenureDto, say: string }} Chip */

/** @param {TenureDto[]} tenures */
const shared = (tenures) => tenures.filter((t) => t.withdrawn === null);

/** The tenures whose withdrawal waits. @param {Pending[]} pending */
const leaving = (pending) => new Set(pending.flatMap(({ change }) => change.change === "withdraw" ? [change.tenure] : []));

/** What starting again shares: every folder still shared, less those the user asked to stop sharing.
 * @param {TenureDto[]} tenures @param {Pending[]} pending @returns {Drafted[]} */
export const kept = (tenures, pending) => {
  const left = leaving(pending);
  return shared(tenures).filter((t) => !left.has(t.id))
    .map(({ path, read_only, label }) => ({ folder: { path, read_only }, label }));
};

/** A folder asked back stays so if the session ended over it. @param {Pending[]} pending
 * @param {RequestId} request @param {FolderOutcome["outcome"]} outcome */
export const settle = (pending, request, outcome) =>
  pending.filter((p) => p.request !== request || (outcome === "ended" && p.change.change === "withdraw"));

/** A withdrawn folder the session can still read, unless a later tenure of it says so or shares it.
 * @param {TenureDto[]} tenures @returns {Chip[]} */
const reachable = (tenures) => tenures.flatMap((t, i) => {
  if (t.withdrawn?.proof !== "reachable") return [];
  const superseded = tenures.slice(i + 1).some((u) =>
    u.path === t.path && (u.withdrawn === null || u.withdrawn.proof === "reachable"));
  return superseded ? [] : [{ kind: "reachable", tenure: t, say: t.withdrawn.say }];
});

/** Shared folders, marked while a withdrawal waits, then those withdrawn but still reachable,
 * then folders waiting to be added, in request order.
 * Until the shell lists tenures, which it always does once a session starts, the shared folders are `opening`.
 * @param {TenureDto[]} tenures @param {Pending[]} pending @param {Drafted[]} opening @returns {Chip[]} */
export function chips(tenures, pending, opening) {
  const left = leaving(pending);
  /** @type {Chip[]} */
  const sharing = tenures.length === 0
    ? opening.map(({ folder, label }) => ({ kind: "chosen", folder, label }))
    : shared(tenures).map((tenure) => ({ kind: "shared", tenure, leaving: left.has(tenure.id) }));
  /** @type {Chip[]} */
  const adding = pending.flatMap(({ request, change, label }) =>
    change.change === "add" ? [{ kind: "adding", request, label, read_only: change.folder.read_only }] : []);
  return [...sharing, ...reachable(tenures), ...adding];
}

/** The transcript's record of a change made, from the tenures published with its outcome.
 * @param {Extract<FolderOutcome, { outcome: "added" | "withdrawn" }>} outcome @param {TenureDto[]} tenures
 * @returns {string | null} */
export function notice(outcome, tenures) {
  const tenure = tenures.find((t) => t.id === outcome.tenure);
  if (!tenure) return null;
  switch (outcome.outcome) {
    case "added":
      return `Now sharing “${tenure.name}”${tenure.read_only ? ", read-only" : ""}.`;
    // The shell words what the withdrawal proves; never strengthen it here.
    case "withdrawn":
      return tenure.withdrawn?.say ?? null;
    default: {
      /** @type {never} */
      const unhandled = outcome;
      return unhandled;
    }
  }
}
