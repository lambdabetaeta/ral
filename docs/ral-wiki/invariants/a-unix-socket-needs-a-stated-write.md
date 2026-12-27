# A Unix socket needs a stated write

**A pathname Unix socket outside the envelope is reachable only under a stated fs write prefix, an fs deny winning; unrestricted fs admits none.**

- A file rule such as ``write: [`absolute $SSH_AUTH_SOCK]`` admits that socket alone; a directory rule admits the sockets beneath it. Binding is a write too.
- A read-only prefix admits none, and neither does an exec-only, net-only or gpu-only grant that leaves fs unrestricted.
- The one exception is macOS's `net`, which admits the resolver socket `/private/var/run/mDNSResponder`. Linux admits no resolver socket: name resolution falls back to DNS over IP.
- Below Landlock ABI 9 every pathname socket a bind shows stays reachable, even offline: a declared limit ([[design/sandbox-limits|sandbox-limits]]).

## Why

A server outside the envelope acts with the user's authority, not the client's projection: tmux voids fs, exec and net confinement, docker.sock admits root, ssh-agent signs as the user. A write is the grant's existing way to name an object, and an exec restriction must not be bypassable through an editor socket merely because fs is unrestricted. The cost: a write covering a deputy's socket admits that deputy, and a writable directory holding a foreign socket lets a child unlink it and bind its own. So exarch's restrictive bases grant no shared temp directory, which may hold other programs' sockets; `$TMPDIR` is session scratch.

## Where

- Linux: `admit_sockets` (`core/src/authority/sandbox/linux/landlock.rs`) opens the typed write prefixes without following symlinks and admits `RESOLVE_UNIX`: a file as itself, a directory lowered onto the shown bind roots by `lowered`. `plan` handles the right from ABI 9. On a host bwrap masks an outright deny, but a write denial's read-only bind lets a socket be connected to; in a guest nothing masks. A write overlapping a denial that nothing hides admits no socket: `RealPath::overlaps_folded` tests it against one `FsLists::exclusion_positions` snapshot, including recorded and current names and targets, without rendering them.
- macOS: `socket_clauses` (`macos.rs`) emits `network-outbound`, `network-bind` and `network-inbound` allows beside each write prefix's `file-write*`, and the same three as denies for each fs deny, write denials included, after the allows.
- Tests: `a_socket_write_grant_admits_only_its_opened_file`, `only_stated_socket_writes_are_lowered_onto_the_bind_roots`, `a_guest_write_overlapping_an_exclusion_admits_no_socket` and `guest_socket_admission_keeps_recorded_and_moved_native_exclusions`, `a_write_denial_keeps_a_bind_wrapper_from_admitting_sockets` (`linux/landlock/tests.rs`); `mac_read_only_and_unrestricted_fs_admit_no_unix_socket`, `mac_fs_deny_withholds_unix_sockets_after_write_allows`, `mac_net_profile_admits_no_unix_socket_but_the_resolver` (`macos.rs`).

## See also

[[decisions/261027_unix-sockets-follow-writes|unix-sockets-follow-writes]], [[internals/linux-envelope|linux-envelope]], [[internals/seatbelt-profile|seatbelt-profile]], [[design/grant|grant]].
