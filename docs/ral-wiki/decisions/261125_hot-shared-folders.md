---
status: active
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [Share, Shares, Exposure, Outcome, MountError, UnmountError, StopEvidence, Withdrawn, MAX_FOLDERS, Survivors, Mark, FROZEN_BUDGET, REQUEST_PATIENCE, PLUG_PATIENCE, instance_id, Hold, rebind_engine, Tenure, Withdrawal, Proof]
---

# Folders are shared and withdrawn while the machine runs

**The machine boots with no folder; every folder, the first included, is mounted and withdrawn while it runs, a withdrawal is certified by a non-lazy guest unmount, and uncertainty ends the machine.** Each sharing is accounted separately, and the agent learns of changes through a harness preface kept apart from the human's text. One change, step by step: [[internals/a-folder-change|a-folder-change]].

## Context

- A folder fixed at boot forces a restart to add one and offers no way to take one back.
- Taking a folder back from a running machine raises two questions. *Who might still hold it?* Engines and the commands they detach can hold a directory, a descriptor or a mapping inside it. *What does the hypervisor prove?* OpenVMM answers a device removal only after the device's units are gone; Virtualization.framework (VZ) offers a settable share on a running virtio-fs device, with no completion and no documented semantics for a running guest.
- Where VZ's behaviour is unknown, the design confirms the outcome through the guest, fails closed, or words its claim down.

## Decision

1. **One path.** No boot word names a folder; every folder arrives by `mount` and leaves by `unmount` on the running machine.
2. **Ordered changes; uncertainty ends the machine.** Expose on the host, then mount in the guest; certify the guest's unmount, then withdraw on the host; report success only after both. A definite refusal leaves the sharing as it was, rollback included. An exposure or withdrawal that may or may not have happened, a passed deadline, a malformed or unexpected reply, or a failed host withdrawal ends the machine at once, and every later call returns the same refusal with its stop evidence. There is no watchdog ([[invariants/an-unconfirmed-sharing-change-ends-the-machine|an-unconfirmed-sharing-change-ends-the-machine]]).
3. **Fence the producers; let the kernel certify.**
   - On the host a change runs under the fleet hold, while no agent takes up an item: no exchange or command runs and no engine is dialled ([[invariants/a-root-is-rebound-only-under-the-hold|a-root-is-rebound-only-under-the-hold]]).
   - In the guest, engines live in their own cgroup, which maintenance freezes; an engine spawned during the freeze joins it before exec and stops there.
   - The certificate is a non-lazy unmount of `/work/<name>`, which succeeds only if nothing in the mount namespace references the mount. It covers the whole guest, which has one mount namespace: jailed commands run unprivileged under `no_new_privs`, user namespaces are off, and engines never unshare it. Engines never pin a folder, since their working directory is `/work`.
   - The window is bounded: the engines' frozen time is checked against `FROZEN_BUDGET` (10 s), under the engine liveness deadline (25 s), and the host's request deadline (60 s) ends the machine. Liveness is never suspended and no reply is manufactured, so a window that outlasts the liveness deadline reads as the engines' loss.
4. **Disjoint roots, plain names.** A new root may not equal, contain or lie inside a live root under any spelling. This is load-bearing for authority: no component of a new root's path is then guest-writable when the hypervisor opens it by path, so the guest cannot redirect a share with a symlink ([[invariants/shared-folders-are-disjoint|shared-folders-are-disjoint]]). A folder's name is one path component, unique among live folders; device tags never leave the machine layer.
5. **`/work` is a read-only directory of mountpoints**, made through a root-only writable alias; a write to `/work` itself fails.
6. **One account per tenure.** A *tenure* is one sharing, from addition to withdrawal. A writable tenure settles its baseline before exposure, is walked after each certified job settlement, and takes one closing walk after a successful withdrawal; a read-only tenure keeps no account. A failed walk is an unavailable account, never an empty one, and an uncertain withdrawal records no closing account ([[invariants/a-folder-account-is-whole-or-unavailable|a-folder-account-is-whole-or-unavailable]]).
7. **One ordered ingress.** Human messages and folder changes enter one queue; a change waits until the work ahead of it has settled and been certified and the hold is granted. Stop and recall withdraw messages, never changes.
8. **The filesystem is the authority; the preface is a courtesy.** Only a human gesture in the window changes folders; no path open to the agent does, and the system prompt names no folder. When the shared map differs from what the agent was told, a preface rides the next human message ([[invariants/the-agent-is-never-told-less-than-is-shared|the-agent-is-never-told-less-than-is-shared]]).
9. **Survivors.** A withdrawal blocked by detached commands names them and changes nothing. Withdrawing again with *stop* stops every command in the machine's exec tree, not only those named, and says so first. Engines are never stopped to free a folder.
10. **The host runtime rebinds.** Run on the host, a session boots once with its opening folders; a later change rebinds the root's engine under the hold, with the new grant stack, working directory and system prompt, and keeps the transcript. Host stacks withhold `detach` (all but `dangerous`), so a rebind reaches every command the session started.

### Transports

| | macOS (VZ) | Windows (OpenVMM) |
|---|---|---|
| At boot | `MAX_FOLDERS` (8) virtio-fs slots, each on the *idle share*: a read-only directory holding one empty file named by the boot's random 128-bit *idle mark* | No folder device |
| Expose | Set a free slot's share to the folder | Hot-add a VPCI virtio-fs device with a fresh tag and instance id |
| Evidence of exposure | The guest's staged mount does **not** show the mark | The tag arrives and mounts |
| Withdraw | Set the slot back to the idle share | Remove the device |
| Evidence of withdrawal | A fresh guest mount of the slot **does** show the mark | The removal's answer, sent only after the device's units are gone |
| `Withdrawn` | `Vacated` | `Removed` |

- A VZ slot is reused only after `Vacated` has shown it idle, so a free slot is always an idle one. The mark is staged privately and never logged ([[invariants/no-guest-process-learns-the-idle-mark|no-guest-process-learns-the-idle-mark]]).
- OpenVMM never reuses a tag or an instance id within a machine.
- Neither hypervisor bounds its half of a change, so the deadline, `PLUG_PATIENCE` (15 s), is the host's own on both.

### What a withdrawal claims

- **`Removed`**: the hypervisor removed the device, so nothing in the machine, its kernel included, reaches the folder.
- **`Vacated`**: no guest process holds the folder and a fresh mount reaches nothing. VZ gives no evidence about handles the guest kernel obtained before the share changed, which matters only to a compromised guest kernel, and the user is told exactly that. A vacated tenure reads as revoked only after an ending whose stop is confirmed; until then its root, and any root inside or around it, cannot be shared again in the session.
- **An ending** says whether the machine was seen to stop; when it was not, every folder it shared is to be treated as still within reach.
- **A host withdrawal** has the rebound stack as its only proof: if the stack no longer reads the folder the session cannot reach it, and otherwise (`dangerous`, or a profile grant covering the folder) the withdrawal says so.
- Never more than is proven: [[invariants/a-withdrawal-never-says-more-than-it-proves|a-withdrawal-never-says-more-than-it-proves]].

## Rejected

- **One multiple-directory share on VZ, replaced on every change.** Fixed slots keep one guest mount path, put no share in the boot, and isolate siblings by device, at the cost of a limit of 8 folders on both platforms.
- **Stopping only the survivors a `/proc` scan names.** The certificate is the non-lazy unmount either way, so neither choice can falsify revocation; they differ in whether "stop sharing" completes. A scan is a snapshot that a fork, a passed descriptor, an `mmap` or a `chdir` escapes, leaving the folder shared against the user's wish; killing the exec tree misses nothing, at the cost of stopping unrelated survivors.
- **Withdrawal by restarting the machine on macOS.** A stronger revocation, at the cost of the root engine's state.
- **Wording a macOS withdrawal as `Removed`.** It would rest the guarantee on undocumented VZ behaviour toward held handles.
- **A watchdog for a stuck change.** The request's deadline already ends the machine, and a manufactured reply would be a claim nothing proved.
- **Boot-time exposure of the opening folders.** The opening folders take the hot path like any other, so if VZ never applied a share to a running machine every macOS addition would be refused, closed and explicit; exposing at boot would be a new decision.

## Consequences

- The guest ABI gains the mounts wire and loses any boot-time folder word, so the boot contract is bumped and older media is refused ([[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]]).
- `vm-manager`'s public boundary carries the share request, the folder limit, the mount and unmount errors, stop evidence, `Withdrawn`, and the folder name and survivor policy from `guest-abi`.
- VZ's forced stop is observed: a graceful stop whose force is unconfirmed refuses.
- The session directory holds VZ's idle share, which teardown and the sweep recognise ([[design/guest-machine#What the host leaves behind|guest-machine]]).
- Exarch has a fleet barrier, a revocable gate, an end-of-exchange transient and prefaced human posts ([[design/agents|agents]], [[internals/session-record|session-record]]).

## Where

- `guest-abi/src/mounts.rs` (`Tag`, `FolderName`, `Mark`, `Survivors`, `Request`, `Reply`), `ports.rs` (`MOUNTS`).
- `ral-guest/src/folders.rs` (staging, the mark, `Vacated`, certified unmount, holder scan), `maintenance.rs` (freeze, thaw, survivors, `FROZEN_BUDGET`), `init/mounts.rs` (the `ral-mounts` thread), `mount.rs` (`/run/ral`, the alias, `/work`).
- `vm-manager/src/shares.rs` (`Shares`, `Exposure`, `Outcome`, `numbered`, `REQUEST_PATIENCE`, `PLUG_PATIENCE`); `machine.rs` (`MAX_FOLDERS`, `MountError`, `UnmountError`, `StopEvidence`, `Withdrawn`); `spec.rs` (`Share`); `lifecycle.rs` (`SessionDisk::idle`).
- `vm-manager/src/vz/` (slots, `setShare`, forced stop); `vm-manager/src/openvmm/hypervisor.rs` (`Devices`), `proto.rs` (`add_vpci_virtio_fs`, `remove_vpci`, `instance_id`).
- `exarch/src/bus/barrier.rs` (`Hold`), `bus/mailbox.rs` (`Gate`, `RebindMode`, `RebindOutcome`), `host.rs` (`try_hold`, `revoke`, `rebind_engine`), `vm.rs` (`Folder::{admit, clear_of, meets, mint}`).
- `desktop/src/assistant/{conversation,gate,runtime,prompt}.rs` (`Tenure`, `judge`, the gate, `Proof`, `preface`); `desktop/src/wire.rs` (`Withdrawal`, `FolderAccount`, `RequestId`).
- `synod/src/grant.rs` (`vm_ceiling`, `host_stack`).
