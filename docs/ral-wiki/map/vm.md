---
generated_at_commit: 0854cd8b8ad7910037e74a547d64e385c8044c52
generated_at_date: 2026-12-23
covers_paths: [guest-abi/, ral-guest/, netgate/, vm-manager/, vm-image/]
---

# Map: the VM stack

**The VM stack is five crates — `guest-abi`, `ral-guest`, `netgate`, `vm-manager`, `vm-image` — layered as [[decisions/261027_the-vm-crates-are-layered|the-vm-crates-are-layered]] fixes.** The idea is [[design/guest-machine|guest-machine]]; inside the guest, [[internals/the-guest|the-guest]]; engine reaping and shutdown, [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]; the network gate, [[design/egress|egress]]. The host harness that drives them (`MachineFactory`, `GuestReaper`, `Guest`) is `exarch/src/vm.rs` (feature `vm`, [[map/exarch|exarch]]). Each crate's `site.rs` registers its typed I/O sites.

## guest-abi/

The std-only leaf every party links; `lib.rs` lists what bumps `boot::CONTRACT` ([[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]]).

- `boot.rs` — `CONTRACT`, `Boot`, `Net`; `command_line` writes and `Boot::read` reads the `ral.` kernel words.
- `ports.rs` — vsock ports `CONTROL`, `NET`, `FACTORY`, `MOUNTS`, `INIT` (`1732`).
- `layout.rs` — guest paths and ids: `WORK`, `SCRATCH`, `HOME`, `GUEST_ID`, `EXEC_CGROUP`, `DETACHED_CGROUP`, `session_cgroup`, `ENGINE_FD`.
- `link.rs` — `LINK` (guest `10.0.2.15/24`, gateway `10.0.2.2`), `PROXY_PORT` (3128), `MTU`.
- `packet.rs` — length-prefixed frames. `codec.rs` — `bounded`, text cut to `MAX_TEXT` (1024 bytes) at a character boundary, and the frame cursor `mounts` and `init` share.
- `mounts.rs` — the folder-request wire: `Request`, `Reply`, `Tag`, `FolderName`, `Mark`, `Survivors`.
- `init.rs` — the engine-serial prologue and PID 1 control wire on `ports::INIT`: `Serial` (`write_prologue`, `read_prologue`), `Request::{Reap, Halt}`, `Answer::{Reaped, NotReaped}`, `NotReaped`, `SESSION_GRACE` (2 s), `REAP_PATIENCE` (5 s), `HOST_REAP_TIMEOUT` (8 s).

## ral-guest/

Binary-only Linux PID 1 over `guest-abi`.

- `main.rs` — refuses a non-init process, then `assemble::assemble`, then `init::serve`.
- `assemble.rs`, `assemble/{plan,run}.rs` — modules, disk probing, session-disk format, overlay root, switch root.
- `mount.rs` — mount primitives, `/run/ral` and the `/work` view, `cgroups`, `ensure_scratch`.
- `init.rs`, `init/{serve,fleet,halt,mounts,requests}.rs` — start-up order; `Fleet`, `admit`, `bury`, `reap_serial`; `attend` and `halt`; the `ral-engine-factory`, `ral-mounts` and `ral-init` threads, the last serving `ports::INIT`.
- `engine.rs` — engine command, environment and spawn; `ENGINE_CGROUP`.
- `cgroup.rs` — `Cgroup`: `make`, `delegate`, `kill`, `finish`.
- `folders.rs` — staging, mount, certified unmount, holder scan, `Vacated`; `maintenance.rs` — freeze, thaw, survivors, `FROZEN_BUDGET`.
- `sysctl.rs` — boot-time kernel settings and `landlock_scopes` (requires Landlock ABI 6 or newer); `reap.rs` — signal blocking and reaping.
- `net.rs`, `pump.rs`, `vsock.rs` — tun setup, the two packet-pump threads, vsock dial and listen.

## netgate/

The host's `CONNECT` gate, and the user-mode TCP/IP stack that brings it a guest's connections, over `ral-core` (`Hosts`, and the traits `Gate` and `Route`) and `guest-abi` (framing).

- `lib.rs` — `run`; re-exports `Config`, `Session`, `CommandGate`, `Dialer`, `System`, `AuditLog`, `LEDGER`.
- `judge.rs` — `Judge::serve`, one connection from its `CONNECT` to its close, over any `Client` stream; `Origin`, which a close shuts and lets nothing fill again. `TUNNEL_CAP` (32) bounds the opening and open tunnels of one guest or one route.
- `stack.rs` — a guest's way in: the smoltcp poll loop, a judge's worker per connection, and `refusal`, what a guest reads of an unlisted host. A finished worker's socket is reaped once closed, or `FIN_GRACE` (30 s) after its output drained.
- `route.rs` (Linux) — a command's way in: `CommandGate` implements `Gate` over a plain `TcpListener`. Dropping the `Route` ends its `accept`, shuts every tunnel and joins nothing; it keeps the first eight hosts refused.
- `connect.rs` — `decode`, the bounded `CONNECT`-head parser; `refusal.rs` — `Refusal` text.
- `vet.rs` — `is_public`, `open`: one resolution, public-address filter, ordered dial, and no dial once the connection is closed.
- `ledger.rs` — `AuditLog`, append-only JSON lines in `LEDGER` (`net-audit.jsonl`); one mutex per process and a file lock across processes serialise append and rotation ([[invariants/no-tunnel-opens-without-its-record|no-tunnel-opens-without-its-record]]).
- `device.rs`, `pipe.rs` — the tun device over the net wire; bounded rings and wakeups.
- `tests/loopback.rs` — a guest's gate end to end over a loopback stack; `tests/route.rs` — a command's, over plain listeners; `tests/common/` — the refusals both must give.

## vm-manager/

Machines and media; the crate root is the public facade.

- `lib.rs` — `available`, `direct`, `detect`; `Backend::here` picks the backend.
- `spec.rs` — `Share`, `Resources`, `SIZE`, `BootArtifact`, `boot_line`.
- `machine.rs` — `Hypervisor`, `Machine`, `Booted`, `Wires`, `MAX_FOLDERS`, `MountError`, `UnmountError`, `StopEvidence`, `Withdrawn`, `HALT_DIAL_PATIENCE` (1 s), `send_halt` (best-effort one-way `Request::Halt` on `ports::INIT`).
- `shares.rs` — `Shares`, `Exposure`, `Outcome`, `numbered`: the backend-independent order of every sharing change; `REQUEST_PATIENCE`, `PLUG_PATIENCE`.
- `media.rs` — `locate`, `Layout::ready`, `RootfsFlavor` ([[invariants/a-boot-image-is-published-only-verified|a-boot-image-is-published-only-verified]]).
- `lifecycle.rs` — `await_dials`, `stop_within`, `SessionDisk`, `sweep`.
- `dial.rs` — `DialBackend`, `DialError`; `error.rs` — the data-only `Error`, worded at the boundary by `Error::worded`, and `GuestConsole`.
- `vz/{mod,config,queue}.rs` — macOS arm64 over Virtualization.framework.
- `openvmm/` — Windows x86_64 ([[decisions/261124_windows-runs-openvmm|windows-runs-openvmm]]): `hypervisor.rs` (`OpenVmm`, `Devices`), `proto.rs` and `ttrpc.rs` (hand-encoded RPC), `relay.rs` (`CONNECT`/`OK`), `process.rs` (job and spawn), `afunix.rs`, `console.rs`, `win.rs`.
- `examples/boot-smoke.rs` — boots an empty guest, reads the `Serial` prologue and starts an engine session with `Attach::fresh` and dispatches through a mute host; exercises sharing, `Reap` and `Halt`.

## vm-image/

Guest media and the packaging gate; `README.md` records the pipeline.

- `common.sh` — shared by `build-rootfs.sh` and `build-boot.sh`.
- `build-rootfs.sh [office|dev]`, `packages-{office,dev}.txt` — a flavour's raw ext4 rootfs in `out/rootfs-<flavor>/`.
- `build-boot.sh` — static `ral-guest` as `/init`, the engine, kernel, initramfs and `boot-manifest.txt`; checks the kernel configuration, including that Yama and Landlock are enabled.
- `build-tools/src/manifest.rs`, `build-tools/src/bin/{media-manifest,check-media}.rs` — `lines`, `read`, `check` record and verify `boot::CONTRACT` and the engine's `PROTOCOL_VERSION` separately; `check-media` runs before GUI packaging.
- `mod.just` — the `just vm::` recipes.
