---
generated_at_commit: e9c1e6196
generated_at_date: 2026-12-28
covers_paths: [guest-abi/, ral-guest/, netgate/, vm-manager/, vm-image/]
---

# Map: the VM stack

**The VM stack is five crates — `guest-abi`, `ral-guest`, `netgate`, `vm-manager`, `vm-image` — layered as [[decisions/261027_the-vm-crates-are-layered|the-vm-crates-are-layered]] fixes.** The idea is [[design/guest-machine|guest-machine]]; inside the guest, [[internals/the-guest|the-guest]]; engine reaping and shutdown, [[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]; the network gate, [[design/egress|egress]]. The host harness that drives them (`MachineFactory`, `GuestReaper`, `Guest`) is `exarch/src/vm.rs` (feature `vm`, [[map/exarch|exarch]]). Each crate's `site.rs` registers its typed I/O sites.

## guest-abi/

The leaf every party links, over std and `rustix`; `lib.rs` lists what bumps `boot::CONTRACT` ([[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]]).

- `egress.rs` — `Host` and `NetPolicy`, pure CONNECT destination data ([[design/egress|egress]]).
- `boot.rs` — `CONTRACT`, `Boot`; `command_line` writes and `Boot::read` reads the `ral.` kernel words.
- `ports.rs` — vsock ports `CONTROL`, `NET`, `FACTORY`, `MOUNTS`, `INIT` (`1732`); `PROXY` (`127.0.0.1:3128`), where a guest's programs find the proxy; `TUNNELS` (32), the most PID 1 carries at once.
- `layout.rs` — guest paths and ids: `WORK`, `SCRATCH`, `HOME`, `GUEST_ID`, `EXEC_CGROUP`, `DETACHED_CGROUP`, `session_cgroup`, `ENGINE_FD`.
- `packet.rs` — length-prefixed frames of at most `LIMIT` (1500 bytes), for `mounts` and `init`. `codec.rs` — `bounded`, text cut to `MAX_TEXT` (1024 bytes) at a character boundary, and the frame cursor `mounts` and `init` share.
- `tunnel.rs` — a tunnel's frames and `carry`, which joins them to a local socket on either side ([[invariants/a-tunnels-end-is-a-message|a-tunnels-end-is-a-message]]); `relay.rs` — for tests, a carrier that tells of no end.
- `mounts.rs` — the folder-request protocol: `Request`, `Reply`, `Tag`, `FolderName`, `IdleMark`, `Survivors`.
- `init.rs` — the engine-serial prologue and PID 1 control connection on `ports::INIT`: `Serial` (`write_prologue`, `read_prologue`), `Request::{Reap, Halt}`, `Answer::{Reaped, NotReaped}`, `NotReaped`, `SESSION_GRACE` (2 s), `REAP_PATIENCE` (5 s), `HOST_REAP_TIMEOUT` (8 s).

## ral-guest/

Binary-only Linux PID 1 over `guest-abi`.

- `main.rs` — refuses a non-init process, then `assemble::assemble`, then `init::serve`.
- `assemble.rs`, `assemble/{plan,run}.rs` — modules, disk probing, session-disk format, overlay root, switch root.
- `mount.rs` — mount primitives, `/run/ral` and the `/work` view, `cgroups`, `ensure_scratch`.
- `init.rs`, `init/{serve,engine_table,halt,mounts,requests}.rs` — start-up order; `EngineTable`, `admit`, `bury`, `reap_serial`; `attend` and `halt`; the `ral-engine-factory`, `ral-mounts` and `ral-init` threads, the last serving `ports::INIT`.
- `engine.rs` — engine command, environment and spawn; `ENGINE_CGROUP`.
- `cgroup.rs` — `Cgroup`: `make`, `delegate`, `kill`, `finish`.
- `folders.rs` — staging, mount, certified unmount, holder scan, `Vacated`; `maintenance.rs` — freeze, thaw, survivors, `FROZEN_BUDGET`.
- `sysctl.rs` — boot-time kernel settings and `landlock_scopes` (requires Landlock ABI 6 or newer); `reap.rs` — signal blocking and reaping.
- `tunnel.rs` — loopback, the listener on `PROXY` and the threads that carry each connection to the host; `vsock.rs` — vsock dial and listen.

## netgate/

The host's `CONNECT` gate, given one stream for each of a guest's connections, over `ral-core` (`own`, `sync`) and `guest-abi` (`NetPolicy`, `TUNNELS`, `tunnel`).

- `lib.rs` — re-exports `Gate`, `Config`, `Dialer`, `System`, `AuditLog`, `LEDGER`.
- `judge.rs` — `serve`, one connection from its `CONNECT` to its close; `refusal`, what a guest reads of an unlisted host.
- `gate.rs` — `Gate`: `admit` judges a stream on a thread of its own, or closes it where `CAP` (twice `TUNNELS`) tunnels are open or the gate has stopped; `stop` sets the flag that every wait of a tunnel asks, `join` waits until the last has closed, half a second or as long as a resolver or a dial already begun. A gate stops after its machine has ended, however that comes about (`Hold`, `finish`, `exarch/src/vm.rs`).
- `connect.rs` — `decode`, the bounded `CONNECT`-head parser; `refusal.rs` — `Refusal` text.
- `vet.rs` — `is_public`, `open`: one resolution, public-address filter, ordered dial, and no dial once the connection is closed.
- `ledger.rs` — `AuditLog`, append-only JSON lines in `LEDGER` (`net-audit.jsonl`); one mutex per process and a file lock across processes serialise append and rotation, and each record opens the ledger under that lock ([[invariants/no-tunnel-opens-without-its-record|no-tunnel-opens-without-its-record]]).
- `tests/loopback.rs` — the gate end to end, over socket pairs and over a relay that tells of no end.

## vm-manager/

Machines and media; the crate root is the public facade.

- `lib.rs` — `available`, `direct`, `detect`; `Backend::here` picks the backend.
- `spec.rs` — `Share`, `Resources`, `SIZE`, `BootArtifact`, `boot_line`.
- `machine.rs` — `Hypervisor`, `Machine`, `Booted`, `TunnelHandler` (takes each stream to `ports::NET` for the machine's life), `MAX_FOLDERS`, `MountError`, `UnmountError`, `StopEvidence`, `WithdrawalProof`, `HALT_DIAL_PATIENCE` (1 s), `send_halt` (best-effort one-way `Request::Halt` on `ports::INIT`).
- `shares.rs` — `Shares`, `ShareBackend`, `ChangeFailure`, `numbered`: the backend-independent order of every sharing change; `REQUEST_PATIENCE`, `PLUG_PATIENCE`.
- `media.rs` — `locate`, `Layout::ready`, `RootfsFlavor` ([[invariants/a-boot-image-is-published-only-verified|a-boot-image-is-published-only-verified]]).
- `lifecycle.rs` — `await_control`, `stop_within`, `SessionDisk`, `sweep`.
- `dial.rs` — `DialBackend`, `DialError`; `error.rs` — the data-only `Error`, worded at the boundary by `Error::worded`, and `GuestConsole`.
- `vz/{mod,config,queue}.rs` — macOS arm64 over Virtualization.framework.
- `openvmm/` — Windows x86_64 ([[decisions/261124_windows-runs-openvmm|windows-runs-openvmm]]): `hypervisor.rs` (`OpenVmm`, `AcceptThread`, `RunningVmm`, `Devices`), `proto.rs` and `ttrpc.rs` (hand-encoded RPC), `relay.rs` (`CONNECT`/`OK`), `process.rs` (job and spawn), `afunix.rs`, `console.rs`, `win.rs`.
- `examples/boot-smoke.rs` — boots an empty guest, reads the `Serial` prologue and starts an engine session with `Attach::fresh` and dispatches through a mute host; exercises sharing, `Reap` and `Halt`.

## vm-image/

Guest media and the packaging gate; `README.md` records the pipeline.

- `common.sh` — shared by `build-rootfs.sh` and `build-boot.sh`.
- `build-rootfs.sh [office|dev]`, `packages-{office,dev}.txt` — a flavour's raw ext4 rootfs in `out/rootfs-<flavor>/`. It carries apt, the release pocket's lists (`main` and `universe`, with English descriptions) and a `policy-rc.d` that starts no service; the build fails unless apt can install from them and search them. The office list holds a small TeX, enough for an article with a BibTeX bibliography; the rest of TeX Live is an `apt install` of Ubuntu's packages, from the same release. In a guest, installing is the engine's ([[decisions/261224_a-guest-install-is-the-engines|a-guest-install-is-the-engines]]).
- `build-boot.sh` — static `ral-guest` as `/init`, the engine, the updates pocket's kernel, initramfs and `boot-manifest.txt`; checks the kernel configuration, including that Yama and Landlock are enabled.
- `build-tools/src/manifest.rs`, `build-tools/src/bin/{media-manifest,check-media}.rs` — `lines`, `read`, `check` record and verify `boot::CONTRACT` and the engine's `PROTOCOL_VERSION` separately; `check-media` runs before GUI packaging.
- `mod.just` — the `just vm::` recipes.
