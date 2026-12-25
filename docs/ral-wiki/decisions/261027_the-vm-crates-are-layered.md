---
status: active
verified_at_commit: b94ee5fd
verified_at_date: 2026-12-14
anchors: [guest_abi, Boot, CONTRACT, Guest, Hypervisor, OpenVmm, LEDGER, session_cgroup]
---

# The VM crates are layered

**`guest-abi` is the one std-only leaf every VM party links, `ral-guest` is the one PID 1, `netgate` owns the audit ledger, and the dependency table below is the allowed graph.**

## Context

A fact shared by the host, the guest and the image tools needs one home, and a crate should link only the authority it exercises. Two copies of the boot grammar or of the machine size drift apart, and a host that links the engine to reach a ledger inherits the engine's dependencies.

## Decision

- `guest-abi` is std only. The host, PID 1, the engine, the products and the image tools share the runtime agreement through it: boot grammar, ports, virtual link, guest layout, packet framing and the folder-request wire.
- `ral-guest` is one binary-only PID 1 that assembles the root and then supervises, with no exec between, and refuses to run as anything but init.
- `ral-core` owns the egress policy data, `netgate` owns the ledger, and `exarch` loads the policy and reads its provider-search bit.
- `vm-manager` owns every machine and its lifecycle, with no privileged half, and holds the machine's size as one constant.
- The guest harness lives in `exarch` behind its default `vm` feature, which the static guest build of the engine leaves out. The shared GUI shell is `desktop`; `synod` and `exarch-gui` are thin products over it ([[decisions/260721_synod-is-a-second-product|synod-is-a-second-product]]).

### The allowed graph

Normal dependencies between workspace crates:

| Crate | May depend on |
|---|---|
| `guest-abi` | none (std only) |
| `ral-derive` | none |
| `ral-core` | `guest-abi`, `ral-derive` |
| `ral-guest` | `guest-abi` |
| `vm-manager` | `guest-abi` |
| `netgate` | `guest-abi`, `ral-core` |
| `exarch` | `ral-core`, `guest-abi`; with `vm`, also `vm-manager`, `netgate` |
| `ral-vm-image-build-tools` | `guest-abi`, `ral-core` |
| `desktop` | `exarch`, `ral-core`, `vm-manager`, `netgate`, `guest-abi` |
| `synod` | `desktop`, `exarch`, `ral-core`, `vm-manager`, `guest-abi` |
| `exarch-gui` | `desktop`, `exarch`, `ral-core`, `vm-manager` |

Dev-only edges: `vm-manager → ral-core` for the boot-smoke example, and `test-util` features of `ral-core`, `exarch` and `netgate` for their own and downstream tests. `netgate` never depends on `exarch`.

No test pins this table; `cargo tree -e normal` checks it by hand.

## Rejected

- **A privileged service crate beside `vm-manager`.** It would hold the Windows hypervisor privilege; OpenVMM run unprivileged leaves none to hold ([[decisions/261124_windows-runs-openvmm|windows-runs-openvmm]]).
- **Host and guest each spelling the ABI.** Drift between two copies is the defect the leaf removes.

## Where

- `guest-abi/src/lib.rs` declares `boot`, `ports`, `layout`, `packet`, `codec`, `mounts`, `init`, and lists what bumps `boot::CONTRACT` ([[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]]); `layout.rs` has `session_cgroup`.
- `ral-guest/src/main.rs`: `assemble::assemble` then `init::serve` ([[internals/the-guest|the-guest]]).
- `vm-manager/src/spec.rs`: `SIZE`, and `boot_line`, the one caller of `guest_abi::boot::command_line`; `machine.rs`: `Hypervisor`, `Machine`; `openvmm/hypervisor.rs`: `OpenVmm`.
- `netgate/src/ledger.rs`: `AuditLog`, `LEDGER`.
- `exarch/src/vm.rs` (feature `vm`): `Guest`, `boot_media`, `available`; `vm-image/build-boot.sh` builds the engine with `--no-default-features`.
- Crate map: [[map/vm|vm]].
