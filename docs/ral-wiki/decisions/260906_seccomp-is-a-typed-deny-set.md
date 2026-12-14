---
status: active
verified_at_commit: 41a1ca7e
verified_at_date: 2026-12-13
anchors: [Filter::ENVELOPE, Filter::envelope_programs, Verdict, Programs, seccomp_programs, x32_guard_program]
---

# The seccomp filter is a typed deny-set

**The envelope's seccomp policy is one typed deny-set value that both compiles to BPF and explains a refusal, so enforcement and explanation cannot drift.**

## Context

- Read against gVisor ([[related/gvisor|gvisor]]), the one untyped enforcer in the envelope was the seccomp program: hand-packed `SYS_*` numbers, where the bwrap argv, the Landlock ruleset and `HostEnvelope` are values tested from literals.
- The cost was visible: diagnosis read an audit record's syscall number and advised widening the grant's fs reads when the call was `ptrace` and no grant was involved.

## Decision

- **A deny-set, not an allow-list.** An envelope runs whatever `exec` admits (compilers, JVMs, `podman`), and an allow-list makes every unanticipated syscall an unattributable SIGSYS ([[design/two-enforcers|two-enforcers]]). The deny-set grows, with argument conditions.
- **Independent of the projection.** The filter is keyed on nothing in the grant, so it is compiled once per process.
- **No mounting and no containers inside a grant.** The mount family is killed; user-namespace creation and `setns` answer `EPERM`, so rootless `podman`, Chrome's sandbox and a nested `bwrap` print their own error, and diagnosis says the envelope refused, not the grant. Mount authority in the payload would undo every deny mask ([[decisions/260906_the-envelope-is-a-process-namespace|the-envelope-is-a-process-namespace]]).
- **A socket names a peer, so families whose peers no grant models are refused, independently of `net`.** Only Unix, IPv4, IPv6 and routing netlink are admitted (`NETLINK_ROUTE` is read-only for an unprivileged socket and needed by `getifaddrs` and `getaddrinfo`), so future families and their module autoloading are refused too. io_uring answers `EPERM`: its socket and connect operations bypass `socket(2)`.
- **One value, two readers.** `Filter::ENVELOPE` compiles to BPF for bwrap and names a denied syscall for diagnosis. Each syscall has one rule and one `why`, repeated verbatim by diagnosis; a const check rejects duplicate syscalls and empty alternatives.
- **Criteria.** `Kill` where no unprivileged program has a legitimate use inside a confined command and the kernel surface is historically exploitable; `Errno` where a legitimate tool may try and should be told no in its own words.
- **`seccompiler` compiles; ral stacks.** A `seccompiler` filter has one `match_action`, so `Kill` and each distinct `Errno` is its own program, each stacked by its own `--add-seccomp-fd`; the kernel keeps the most severe result, so order is immaterial. `clone3` answers `ENOSYS`, so glibc and Rust std fall back to `clone`, whose flags the filter can read.
- **The x32 guard is ral's.** `seccompiler`'s prologue compares `seccomp_data.arch` only; x32 shares `AUDIT_ARCH_X86_64` and differs in bit 30 of `nr`, so an x32 call would match no rule and pass. A further x86-64 program closes it.

## Rejected

- **An allow-list:** right for gVisor's one fixed Sentry, wrong for an envelope that runs arbitrary programs.
- **A `socket` rule keyed on `net: false`:** `--unshare-net` already holds `net`, and a second copy of a promise is a place for two enforcers to disagree.
- **Folding `ENOSYS` into `EPERM`** to save a program: the `clone3`-to-`clone` fallback is keyed on `ENOSYS`.

## Consequences

- Refused families break: `lsusb` and libudev monitors (`NETLINK_KOBJECT_UEVENT`), the kernel backends of cryptsetup and OpenSSL's afalg engine (`AF_ALG`); `sudo` and PAM tools warn (`NETLINK_AUDIT`); `ss` falls back to `/proc/net` (`NETLINK_SOCK_DIAG`).
- io_uring runtimes fail at startup, as on a host with `kernel.io_uring_disabled=2`.
- `chroot` is not denied: harmless without mount.

## Where

- `Filter::ENVELOPE`, `Verdict`, `Filter::envelope_programs` and `x32_guard_program`: `core/src/authority/sandbox/linux/seccomp.rs`; the compiled `Programs` they build, and the jail installs, are `core/src/process/seccomp.rs`.
- Read by launch through `seccomp_programs` (`core/src/authority/sandbox/linux.rs`) and by diagnosis through `Filter::explain` (`core/src/authority/sandbox/diag/linux.rs`).
- See also [[decisions/260906_landlock-exec-layer|landlock-exec-layer]], `docs/SPEC.md` §12.11.
