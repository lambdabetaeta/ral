---
status: active
verified_at_commit: bb71ca623
verified_at_date: 2026-12-19
anchors: [admit_sockets, socket_clauses, Rights::RESOLVE_UNIX, RESOLVER_SOCKET]
---

# Unix sockets follow writes

**A pathname Unix socket bound outside the envelope is reached through the write that covers its path, an fs deny winning; a grant that restricts programs, the network or the GPU and names no place to write opens none.** The rule and its rendering are [[invariants/a-unix-socket-is-reached-where-one-may-write|a-unix-socket-is-reached-where-one-may-write]]; this page records why it has this shape.

## Context

- **A socket admits the process behind it.** A server outside the envelope acts with the user's authority, not the client's projection: tmux voids fs, exec and net confinement (a tmux socket under a bound host `/tmp` is a full escape), docker.sock admits root, the user bus can `systemd-run --user` outside the projection, ssh-agent signs as the user. This is the deputy class of `launchservicesd`, which the macOS base withholds ([[internals/seatbelt-profile|seatbelt-profile]]).
- Landlock ABI 9 (Linux 7.1) can confine pathname-socket resolution; Seatbelt can confine socket paths by prefix.

## Decision

- **A socket is reached through the grant's existing name for an object, a write.** Binding is a write too. A file rule admits that socket alone, a directory rule the sockets beneath it.
- **A grant that restricts anything but files must name its places.** An exec-only, net-only or gpu-only grant leaves writing everywhere, and must not be bypassable through tmux or an editor socket because of it. A grant that only denies files says all that it means, and leaves the other sockets open.
- **Nesting and denials only narrow.** So the outer grant decides: what it shuts, a write named within it does not open.
- **One resolver exception, on macOS:** `net` admits `/private/var/run/mDNSResponder`. Linux admits none: with its socket refused, nss-resolve answers `UNAVAIL`, and the stock `resolve [!UNAVAIL=return] dns` line continues to DNS over IP; the nscd client falls back likewise. Losing LLMNR and mDNS does not justify another kind of shown object.
- **Below ABI 9 the gap is declared, not patched**: every pathname socket a bind shows is reachable ([[design/sandbox-limits|sandbox-limits]]).

## Rejected

- **A separate `sockets:` field:** admitting one socket would make an exec-only grant restate fs; the write spelling already names the object.
- **Every write opens its sockets, `` `any `` too, whatever else is restricted:** the shortest rule, and the only one under which nesting stays symmetric and no extension shuts a socket, but it leaves tmux and editor sockets reachable from a grant that restricts only exec.
- **A seccomp `AF_UNIX` rule for old kernels:** seccomp sees a pointer, not the path, and would refuse every Unix socket, local ones included.

## Consequences

- **A write covering a deputy's socket admits the deputy**: writing `~/.docker` admits root, writing `~/.gnupg` admits signing. This is the same concession as writing meets running ([[design/grant|grant]]).
- **A writable directory holding a foreign socket lets a child unlink it and bind its own**, intercepting the user's later clients.
- So the restrictive bundled profiles write only `cwd`, `gitdir` and `scratch`, and grant no shared temp directory, which may hold other programs' sockets; exarch points `$TMPDIR` at the session scratch ([[decisions/261022_own-files|own-files]]). A foreign socket already under `cwd` or `gitdir` is still admitted.
- A server bound by one launch is unreachable from a sibling launch unless its socket lies under a stated write; `spawn { postgres -k ./s }` followed by `psql` normally has that write.

## Where

- `admit_sockets`: `core/src/authority/sandbox/linux/landlock.rs`; `Rights::RESOLVE_UNIX`: `core/src/process/landlock.rs`.
- `socket_clauses` and `RESOLVER_SOCKET`: `core/src/authority/sandbox/macos.rs`.
- See also [[internals/linux-envelope|linux-envelope]], [[map/core/authority|authority]].
