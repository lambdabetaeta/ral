/** @typedef {import("./bindings/SharedFolderDto.ts").SharedFolderDto} SharedFolderDto */
/** @typedef {import("./bindings/ChosenFolder.ts").ChosenFolder} ChosenFolder */
/** @typedef {import("./bindings/FolderChange.ts").FolderChange} FolderChange */
/** @typedef {import("./bindings/FolderOutcome.ts").FolderOutcome} FolderOutcome */
/** @typedef {import("./bindings/FolderRequestId.ts").FolderRequestId} FolderRequestId */
/** A change sent and not yet answered; `label` is the host folder as the user knows it. */
/** @typedef {{ request: FolderRequestId, change: FolderChange, label: string }} Pending */
/** A folder picked before any session shares it; `label` is the host folder as the user knows it. */
/** @typedef {{ folder: ChosenFolder, label: string }} Drafted */
/** @typedef {{ kind: "shared", folder: SharedFolderDto, leaving: boolean } | { kind: "adding", request: FolderRequestId, label: string, read_only: boolean } | { kind: "chosen", folder: ChosenFolder, label: string } | { kind: "reachable", folder: SharedFolderDto, say: string }} Chip */

/** @param {SharedFolderDto[]} folders */
const shared = (folders) => folders.filter((t) => t.withdrawn === null);

/** The folders whose withdrawal waits. @param {Pending[]} pending */
const leaving = (pending) => new Set(pending.flatMap(({ change }) => change.change === "withdraw" ? [change.folder] : []));

/** Those still unanswered once `request` is. @param {Pending[]} pending @param {FolderRequestId} request */
export const settle = (pending, request) => pending.filter((p) => p.request !== request);

/** A withdrawn folder the session can still read, unless a later sharing of it is readable or still shared.
 * @param {SharedFolderDto[]} folders @returns {Chip[]} */
const reachable = (folders) => folders.flatMap((t, i) => {
  if (t.withdrawn?.proof !== "reachable") return [];
  const superseded = folders.slice(i + 1).some((u) =>
    u.path === t.path && (u.withdrawn === null || u.withdrawn.proof === "reachable"));
  return superseded ? [] : [{ kind: "reachable", folder: t, say: t.withdrawn.say }];
});

/** Shared folders, marked while a withdrawal waits, then those withdrawn but still reachable,
 * then folders waiting to be added, in request order.
 * Until the shell lists folders, which it always does once a session starts, the shared folders are `opening`.
 * @param {SharedFolderDto[]} folders @param {Pending[]} pending @param {Drafted[]} opening @returns {Chip[]} */
export function chips(folders, pending, opening) {
  const left = leaving(pending);
  /** @type {Chip[]} */
  const sharing = folders.length === 0
    ? opening.map(({ folder, label }) => ({ kind: "chosen", folder, label }))
    : shared(folders).map((folder) => ({ kind: "shared", folder, leaving: left.has(folder.id) }));
  /** @type {Chip[]} */
  const adding = pending.flatMap(({ request, change, label }) =>
    change.change === "add" ? [{ kind: "adding", request, label, read_only: change.folder.read_only }] : []);
  return [...sharing, ...reachable(folders), ...adding];
}

/** The note beside a folder name. `working` means a job is running.
 * @param {Chip} chip @param {boolean} working @returns {string | null} */
export function chipNote(chip, working) {
  if (chip.kind === "reachable") return "still reachable";
  if (chip.kind === "shared" && chip.leaving) return working ? "readable until this job ends" : "stopping…";
  return null;
}

/** The transcript's record of a change made, from the folders published with its outcome.
 * @param {Extract<FolderOutcome, { outcome: "added" | "withdrawn" }>} outcome @param {SharedFolderDto[]} folders
 * @returns {string | null} */
export function notice(outcome, folders) {
  const folder = folders.find((t) => t.id === outcome.folder);
  if (!folder) return null;
  switch (outcome.outcome) {
    case "added":
      return `Now sharing “${folder.name}”${folder.read_only ? ", read-only" : ""}.`;
    // The shell words what the withdrawal proves; never strengthen it here.
    case "withdrawn":
      return folder.withdrawn?.say ?? null;
    default: {
      /** @type {never} */
      const unhandled = outcome;
      return unhandled;
    }
  }
}
