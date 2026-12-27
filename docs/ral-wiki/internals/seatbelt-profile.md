---
verified_at_commit: 1a05dbbd7
verified_at_date: 2026-12-26
anchors: [apply_profile, build_profile, Profile, emit_fs_restricted, emit_exec_rules, emit_lookups, emit_pins, socket_clauses, gpu_caches, WITHHELD_SERVICES, Denials::hint, collect_output]
---

# The Seatbelt profile: an object policy in a name language

**Seatbelt judges names, so the profile spells ral's object policy as names: both firmlink spellings, ancestor lookups, pinned parents, and every deny after the allows it carves.** ral judges objects ([[decisions/261021_one-path|one-path]]); every line of `core/src/authority/sandbox/macos.rs` that is not a straight rendering of a grant is the cost of saying the second in the first. Where the profile and ral disagree, first ask whether ral asks for more than the kernel's resolver would, before making the profile say more.

## What names need

- **Two spellings per path.** `/tmp` is a firmlink to `/private/tmp`, and the kernel presents a lookup under whichever spelling the process used, so every rendered name carries both, denies included (`render_real`, `render_excluded`).
- **Allowances render resolved.** Every read, write and run allowance is its resolved real position with its firmlink twin and nothing else, so a symlink put in an allowance's place reaches nothing. Exclusions render from the real paths their walks held, never from the text as written.
- **Ancestor lookups.** `(allow file-read* (subpath P))` does not make `P` reachable, because Seatbelt gates each directory lookup on the way. Every proper ancestor of every granted name gets `(allow file-read-metadata (literal …))` (`emit_lookups`, the one emitter for the fs, exec and GPU sections). Metadata suffices, since search is all a resolver holds on an ancestor, ral's own walk included; a readable ancestor would be a listable one.
- **Intermediate links.** Holding a symlink needs `file-read-data` where traversing a directory needs only metadata. Each name the granted walk passed (`Trace::passed`: each link followed, a chain's middle ones included, each directory a `..` climbed out of) is allowed as a `file-read-metadata` literal and a `file-read-data` literal guarded by `(vnode-type SYMLINK)`. A directory or file replacing that link gains no data access, and the spelling reaches the object while it leads there and nothing beneath it once retargeted.
- **Spellings that fold.** Seatbelt's matchers fold case and normalisation themselves, so an exclusion is rendered once under its stored name ([[internals/name-identity|name-identity]], [[decisions/261006_denies-hold-under-every-spelling|denies-hold-under-every-spelling]]). The residual is on the allow side: on a case-sensitive volume an allow on `Work` also admits the distinct `work`, and SBPL has no exact match to say otherwise.
- **Pinned parents.** Every proper ancestor of a deny within a write prefix is `(deny file-write-unlink (literal …))`, `literal` and never `subpath`, so its entries stay mutable ([[invariants/a-denys-ancestors-cannot-move|a-denys-ancestors-cannot-move]], [[internals/holding-a-deny|holding-a-deny]]). Each written place is itself unlink-denied, and no link may be made at its name: on Linux its mountpoint does as much, and the next grant would follow what took its place. ral's own file is write-denied and its ancestors unlink-denied in every profile, whatever the grant, so a command cannot swap the ral that confines its children.

## Order is the policy

**Seatbelt is last-match-wins, so every deny is emitted after every allow it carves, not merely after its own.** `Profile` is a record whose field order is that precedence, and its `Display` writes the sections in it after the base:

1. fs allows (read and write subpaths with their lookups, GPU caches, socket allows);
2. exec rules, every positive clause then every negative one;
3. exec ancestors, the lookups the exec allows need;
4. fs denies: each exclusion, and the refusal of every program the fs does not read;
5. pins: the parents and ral's own file;
6. the `net` and `gpu` sections, only where the frame leaves them on.

`mac_profile_exec_denies_follow_their_allow_and_deny_no_reads` pins the exec order and `mac_fs_deny_withholds_unix_sockets_after_write_allows` the socket order. The `net` and `gpu` allows grant IP endpoints, Mach services and IOKit classes, no path an fs deny covers, with one exception: the resolver socket, a literal path allowed after the denies. Depth grants no exception within a group, so an exclusion beats every allowance exactly as the guard does ([[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]]).

## What `build_profile` renders

- **fs, `Restricted`.** The read prefixes (which already carry the read floor and the write prefixes) as `file-read*` subpaths, the write prefixes as `file-write*` subpaths, then each exclusion denying reading, writing, linking (`file-link`, so a second name elsewhere cannot bypass the deny) and running, a write denial only writing and linking. `/dev` is in the read floor, so terminals are denied by device name after the allows (`TERMINALS`): every window of the user's is there, and job control guards a terminal only from the sessions it controls. `/dev/tty` still opens. Then `(deny process-exec (require-not (require-any (subpath …) …)))` over the read region, or plain `(deny process-exec)` where nothing is read: Seatbelt starts a program it may not read, so *running reads* is a clause here, not a kernel property. `Unrestricted` passes `(allow file-read*)` and `(allow file-write*)`, so an exec-only grant enters the sandbox without clamping the agent's cwd or `HOME`.
- **exec.** `Unrestricted` renders `(allow process-exec)`, and so does `Any`, with the table's exclusions after it. Positive clauses are `process-exec` alone, by `subpath` for a directory and `literal` for a file; carriers arrive among them as file allows ([[decisions/261004_exec-carriers|exec-carriers]]). A negative clause denies each position an exclusion holds, and a name veto is `(deny process-exec (regex "/name$"))`, the name wherever it resolves, with the regex metacharacters escaped. Every path is spliced as an escaped `"…"` literal, never the raw `#"…"`, which has no escape, so no byte can end the literal. **Exec exclusions deny no reads:** reading is fs's to decide, and a veto would otherwise hide every same-named file. ral's binary is not admitted: it is an ordinary file the table admits or not, and bundled tools run in the confined child, which reads it through fs. This layer reads no argv; its job is the interpreter-bypass class the guard never sees (`sh -c`, `env`, `xargs`, `find -exec`) ([[design/two-enforcers|two-enforcers]]).
- **Unix sockets** follow writes: unless the stack shuts them, each write prefix allows `network-outbound`, `network-bind` and `network-inbound` over its path, each deny the same three as denies, after the allows ([[invariants/a-unix-socket-is-reached-where-one-may-write|a-unix-socket-is-reached-where-one-may-write]]).
- **net.** Only a stack that does not deny the network appends `macos-net.sbpl`: every IP endpoint, loopback included (Seatbelt has no per-address rules), the resolver socket `RESOLVER_SOCKET`, and the Mach services configd, dnssd and trustd. Never `(allow network*)`, which also admits every Unix socket, ssh-agent's among them. Offline, the base's silence closes DNS: `getaddrinfo` reaches mDNSResponder only through `network-outbound`. A write covering the resolver admits it, which can carry an attacker-chosen DNS query label out even offline ([[design/sandbox-limits|sandbox-limits]]).
- **gpu** is enforced by absence like net. Only a frame that does not withhold the GPU appends `macos-gpu.sbpl`: `iokit-open` of `AGXDeviceUserClient` and `IOSurfaceRootUserClient`, and `mach-lookup` of `com.apple.MTLCompilerService`. Metal's caches are paths, so `gpu_caches` renders the per-user `com.apple.metal`, `com.apple.metalfe` and `com.apple.gpuarchiver` caches from `confstr(_CS_DARWIN_USER_CACHE_DIR)`, both spellings, among the fs allows so a deny still wins; an unresolvable cache directory renders none. The residual: that write access lets a confined child alter caches unconfined programs read.

## The base, `macos-base.sbpl`

**The policy-independent preamble: `(deny default)` and the carve-outs every process needs,** inlined by path at build time because a grant's admits are variable-length. Each rule carries its reason in the file; the ones that argue a choice:

- **Mach services are named, never wholesale,** since a Mach name reaches a daemon that acts on the user's behalf outside the profile. Admitted: `com.apple.dyld`, the notification center, opendirectoryd's libinfo and membership (`getpwuid`, `whoami`), and the loggers. Withheld, each with its reason as data in `WITHHELD_SERVICES` so the denial hint can quote it: `launchservicesd` (`open -a Terminal ./payload.command` would be a full escape, `open https://…` egress offline), the pasteboard, and `SecurityServer`, which hands out keychain items. Withholding securityd costs cargo's bundled libgit2 its TLS handshake, so exarch tells cargo to fetch through the `git` binary (`CONFINED_TOOL_SETTINGS`).
- **`(allow signal (target same-sandbox))`** binds sending only: descendants share the instance, two per-command children of one grant do not.
- **`(allow file-ioctl)`, less `TIOCSTI`:** a full-screen child needs `tcsetattr`, and a shell job control, on a terminal that is its own ([[invariants/a-confined-command-never-holds-the-persons-terminal|a-confined-command-never-holds-the-persons-terminal]]). Denying `TIOCSTI` keeps keystroke injection refused should Seatbelt's `hid-control` gate move; it is written as a number, since the compilers of macOS 13 and 14 bind no such name.
- **Process, memory and device carve-outs:** `process-fork` (gated apart from exec), `sysctl-read`, `(allow file-read* (literal "/"))` for dyld, the write of `/dev/null`, `/dev/zero`, `/dev/tty` and `/dev/dtracehelper`, the ICU timezone database, two POSIX shared-memory reads, and Python multiprocessing's `/mp-` and `/psm_` names.
- **`sysctl-read` stays open:** narrowing it does not close the `KERN_PROCARGS2` read of other processes' argv and environment ([[design/sandbox-limits|sandbox-limits]]).

`mac_profile_names_every_mach_service` holds the Mach shape.

## Entry and diagnosis

- **Entry.** `apply_profile` calls `sandbox_init_with_parameters` after the trampoline has started, so its own image is already mapped. A lineage already inside a profile gets `EPERM`, since profiles do not stack, and the launch is refused as `SeatbeltFailure::AlreadyConfined`, with Seatbelt's own error attached, rather than run under the wider profile.
- **Diagnosis runs only after a confined command fails.** `Denials::hint` lists what was denied to the program, at most three, a service of `WITHHELD_SERVICES` with its reason, and says in one sentence which part of a grant withholds a path, a program, the network, the GPU or a service.
- **The collector reads only this program's records.** It runs `/usr/bin/log show --style ndjson` with a 2-second deadline and a 1 MiB stdout ceiling, over a window measured from immediately before spawn, in whole seconds plus one. It selects `Sandbox: ` events for the program's pid: the child's own, or under a supervisor the one that `started` names (`ChildHandle::program`); descendants' records do not enter the hint ([[internals/an-external-end-to-end|an-external-end-to-end]]). Operands are inert: control characters are escaped and truncation after 512 scalar values is marked. A collector failure leaves the command's own error alone.
- **Tried on macOS 27.** On 25 December 2026 every sandbox test passed on macOS 27.0.1, built with its SDK. CI's Mac job and the release builds run there.

See also [[map/core/sandbox|sandbox]], [[design/two-enforcers|two-enforcers]].
