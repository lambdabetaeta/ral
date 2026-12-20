---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
against: [design/two-enforcers, design/guest-machine, design/egress, decisions/260906_seccomp-is-a-typed-deny-set]
---

# gVisor

**gVisor answers a confined program's system calls by reimplementing the Linux kernel ABI in userspace; ral narrows what a program may ask the real kernel and leaves reimplementation-strength isolation to the synod guest machine.**

In Google's `runsc` the *Sentry*, written in Go, intercepts every system call a container makes and answers most itself; the *Gofer*, a second process, serves the filesystem calls the Sentry does not. Each runs under its own fixed seccomp allow-list, since each is one program whose syscall surface is known in advance.

## Where ral stands

- **A confined command talks to the real kernel.** ral composes bwrap, Landlock and seccomp under two enforcers and narrows what the program may ask; it never answers on the kernel's behalf ([[design/two-enforcers|two-enforcers]]).
- **The Sentry's job is the guest's.** Where hostile code needs a kernel of its own between it and the host, ral's boundary is the synod guest, a virtual machine whose kernel nothing on the host shares ([[design/guest-machine|guest-machine]]).
- **ral's seccomp filter is a deny-set.** An allow-list suits one fixed program. An envelope runs whatever `exec` admits, so an allow-list would turn every unanticipated system call into an unattributable kill ([[decisions/260906_seccomp-is-a-typed-deny-set|seccomp-is-a-typed-deny-set]]).
- **Network is a veto in the grant and a host list in the guest.** `grant`'s `net` axis withholds the network or leaves it; a guest's egress tunnels only to port 443 of exact allowed hostnames ([[design/egress|egress]]).
- **No OCI.** `runsc` is a container runtime; ral has no image, bundle or `runc` shim.

## What ral borrows

- **Typed syscall rules.** `runsc`'s filters are Go values naming a system call and its allowed argument shapes, compiled to BPF at startup. ral's deny-set likewise renders to BPF and supplies the possible causes for a `SIGSYS` hint, not the syscall this command attempted.
- **Weakenings as data.** `runsc` returns what a configuration gives up as a value for the caller to print. ral probes which envelope invariants a host cannot hold into one value, so the envelope's rendering is pure in it and a confined command never meets a gap silently.
- **Confining the confiner.** The Gofer, trusted with real filesystem access, runs under a tighter filter than the Sentry. ral applies one deny-set to every payload; a filter keyed on which payload runs, such as a bundled tool, would be the analogue.
