---
status: active
amended_by: [decisions/261125_hot-shared-folders, decisions/261218_a-location-makes-and-reaps]
verified_at_commit: a31af0f9
verified_at_date: 2026-12-18
anchors: [OpenVmm, Devices, SessionDisk, SESSION_BYTES, HypervisorPlatformOff, NoVmm, NoPlainSpelling, SocketPathTooLong, Unanswered, create_vm, EXIT_RESET, VmmFailed]
---

# Synod's Windows machine is OpenVMM on WHP, run as the user

**On Windows synod boots its guest in an unprivileged `openvmm.exe` on the Windows Hypervisor Platform (WHP), spawned under the user's own token: no Host Compute System (HCS), no service, no elevation, no VHD.** The machine is the one macOS boots — a read-only raw rootfs, a sparse raw session disk, virtio-fs folders, vsock connections, no network adapter — and one process holds it for its whole life ([[design/guest-machine|guest-machine]]).

## Context

- Synod needs an empty machine that it alone owns, not a Linux environment.
- HCS serves only administrators and members of Hyper-V Administrators, a group whose members may attach a physical disk to a machine and so read beneath every NTFS permission. Any route through HCS puts that privilege either in the user or in a service.
- WHP is the hypervisor API any user may call once the platform feature is on. OpenVMM is an MIT-licensed user-mode VMM over it that speaks VMBus storage, hybrid vsock and virtio-fs over VPCI. Together they need no privilege at run time.

## Decision

- **One child process, staged beside synod.** `openvmm.exe` is built from pinned upstream with only the WHP backend and ships as a bundle resource. It is found beside the running executable or in the checkout's build output, never on `PATH` and never in a granted folder, and is spawned by absolute path. Its RPC framing is hand-encoded, with golden tests that run on every host, so no third-party crate is taken for it.
- **Refuse before boot.** WHP is probed through its DLL loaded from System32 only, so a planted DLL cannot answer and a missing feature is a refusal naming the feature to enable, not a process that fails to start. A missing `openvmm.exe` is refused naming where it was sought. There is no fallback backend.
- **Direct kernel boot from raw disks.** Kernel, initramfs and command line, as on macOS, with both disks on one VMBus SCSI controller: the shared rootfs read-only, the session disk writable and marked sparse before it is sized, since NTFS otherwise writes every zero. A volume that cannot mark a file sparse is refused.
- **Folders are virtio-fs devices hot-added over VPCI** ([[decisions/261125_hot-shared-folders|hot-shared-folders]]); the machine is created with none. Every path OpenVMM receives is in Windows' plain spelling, and a path whose plain spelling does not read back as itself (a trailing dot or space, a device name) is refused, since it would share a different folder from the one granted. Each is mounted with `uid=` and `gid=` set to `GUEST_ID`, so every file shows the guest's commands as its owner: a file made on the host would otherwise show uid 0, and they could not `chmod` it, nor replace it with `>`, which keeps the owner.
- **Every connection uses OpenVMM's hybrid vsock relay over `AF_UNIX`.** A guest connection to a port is relayed to a listener synod binds before the machine resumes; a host dial into the guest writes `CONNECT <port>` and reads a bounded `OK`. Host dials to `FACTORY`, `MOUNTS` and `INIT` therefore work on Windows for helper and replacement engines, folder changes, session reaping and shutdown.
- **A Job Object is the machine's lifetime.** The child runs in an anonymous kill-on-close job with no breakaway, inherits only `NUL` and its log as standard handles and a three-variable environment, and works in the session directory: a synod that dies by any means takes OpenVMM with it. Readiness is the first successful RPC connection, never OpenVMM closing stdout, which an unrelated process could delay by inheriting the pipe end.
- **Teardown is a halt request and the process handle, never an RPC.** Shutdown sends guest PID 1 a best-effort halt on its init port, so the guest powers off even with a connection still open ([[decisions/261218_a-location-makes-and-reaps|a-location-makes-and-reaps]]); it then waits for OpenVMM's exit and terminates the job past the stop grace. Guest power events are exit codes (shutdown, reset, crash, watchdog); any other code is OpenVMM's own failure.
- **One session directory under a 107-byte `AF_UNIX` budget.** The lease, the disk and every socket live in the one private session directory ([[design/guest-machine#What the host leaves behind|swept]]); a socket path over 107 bytes is refused, telling the user to point `TMP` and `TEMP` at a short folder.
- **The console is a named pipe synod serves** before the machine exists, granted to the user alone and refusing remote clients.

## Rejected

- **WSL.** It needs no privilege, but a distribution is a guest in a shared utility VM with `/mnt/c` mounted, Windows interop in `binfmt_misc` and siblings that outlive a session: the negation of an empty machine.
- **HCS with the user in Hyper-V Administrators.** The physical-disk read rules it out.
- **HCS behind a `LocalSystem` machine broker.** Elevating synod, which hosts a model driving a shell, is out, so a service would hold the privilege. It needs impersonation, socket duplication across processes, a versioned pipe protocol, a machine-wide cache and an installer fragment, becomes the part of synod most in need of review, and offers no host-to-guest dial for helper engines.
- **Hyper-V's WMI provider.** It manages persisted, named machines that outlive their creator; synod wants an unnamed one that dies with its process.
- **A UEFI machine with a unified kernel image.** It adds a boot partition and a packaging step that fuses kernel, initramfs and command line; direct boot keeps one boot shape on both platforms.
- **Plan 9 over `AF_HYPERV`, and VHD disks.** The HCS transports; virtio-fs, raw disks and hybrid vsock are the same on both platforms.
- **Teardown by RPC.** OpenVMM serialises its RPCs and ignores their deadlines; the exit code says the same and cannot hang.
- **An integration-component shutdown or a guest `poweroff` shim.** Both race the inside-out halt that PID 1 already ends with a power-off.
- **A separate runtime directory for sockets.** With no epoch in its name, no sweep could reclaim it.

## Consequences

- **OpenVMM's device emulation runs with the user's full token.** A guest escape into it reaches every file the user can, weaker at the host boundary than HCS's per-VM account or VZ's sandboxed service; it buys the absence of any privileged component, since a user token cannot open a physical drive. `openvmm.exe` is not further confined (restricted token, low integrity or AppContainer).
- A guest ABI change forces a media rebuild on both platforms ([[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]]).

## Where

- `vm-manager/src/openvmm/hypervisor.rs`: `OpenVmm`, `available`, the WHP probe, the `openvmm.exe` search, `Devices`.
- `vm-manager/src/openvmm/proto.rs`: `create_vm`, `add_vpci_virtio_fs`, `remove_vpci`, `instance_id`, `EXIT_SHUTDOWN`, `EXIT_RESET`, `EXIT_CRASH`, `EXIT_WATCHDOG`; `ttrpc.rs`: the RPC client.
- `vm-manager/src/openvmm/relay.rs` (`CONNECT`/`OK`), `process.rs` (job, spawn, environment), `afunix.rs` (the 107-byte budget), `console.rs` (pipe and logs), `win.rs` (`plain`, `sparse`, `private_directory`).
- `vm-manager/src/lifecycle.rs`: `SessionDisk`, `SESSION_BYTES`, `stop_within`, `sweep`. `vm-manager/src/dial.rs`: `DialError::Unanswered`. `vm-manager/src/error.rs`: `HypervisorPlatformOff`, `NoVmm`, `NoPlainSpelling`, `SocketPathTooLong`, `VmmFailed`, `ForcedStop`.
- `scripts/build-openvmm.ps1`, `synod/tauri.bundle.windows.conf.json`: building and staging.
