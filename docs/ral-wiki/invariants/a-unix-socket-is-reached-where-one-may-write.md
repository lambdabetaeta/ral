# A Unix socket is reached where one may write

**A pathname Unix socket outside the envelope is reached only where the stack writes, and nowhere if some grant, with those around it, leaves writing everywhere yet restricts programs, the network or the GPU.**

- A file rule such as ``write: [`absolute $SSH_AUTH_SOCK]`` admits that socket alone; a directory rule admits the sockets beneath it. Binding is a write too.
- **A denied place keeps its sockets**, whether it is denied for reading or for writing, and those beside it stay open.
- **A grant that only denies files leaves every other socket open.** One that restricts programs, the network or the GPU and names no place to write opens none, `` `any `` and `` `absolute / `` alike.
- **Neither a nested grant nor a denial opens a socket.** The outermost grant that names where one writes ends the search for a grant that shuts them (`GrantStack::shuts_sockets`): what restricts programs inside it leaves its sockets as they are, and what restricts them around it has shut them for good. Peers open what each opens alone. Independent chains are read oldest first, a launch ceiling before what was recorded above another.
- **Two laws of the tables do not carry over**, since a grant about the GPU alone must open nothing and one about files must not shut the user's agent. The order of nesting counts. And an extension can shut: one that lets `/` be written, added to a base that restricts more than files.
- The one exception is macOS's `net`, which admits the resolver socket `/private/var/run/mDNSResponder`. Linux admits no resolver socket: name resolution falls back to DNS over IP.
- Below Landlock ABI 9 every pathname socket a bind shows stays reachable, even offline: a declared limit ([[design/sandbox-limits|sandbox-limits]]).

## Why

A server outside the envelope acts with the user's authority, not the client's projection: tmux voids fs, exec and net confinement, docker.sock admits root, ssh-agent signs as the user. A write is the grant's existing way to name an object, and an exec restriction must not be bypassable through an editor socket merely because fs is unrestricted. If a stack that restricts programs alone opens none, one that denies a file as well may not open more, or a denial would widen; so the rule looks at the whole stack from the outside in. The cost: a write covering a deputy's socket admits that deputy, and a writable directory holding a foreign socket lets a child unlink it and bind its own. So exarch's restrictive bases grant no shared temp directory, which may hold other programs' sockets; `$TMPDIR` is session scratch.

## Where

- `SandboxProjection::of` records the answer once, as `FsLists::sockets_shut`; both backends read it.
- Linux: `admit_sockets` (`core/src/authority/sandbox/linux/landlock.rs`) gives the write table to the walk that serves programs (`expand`), admitting `RESOLVE_UNIX`: a place without a denied one inside is admitted whole, and on the way down to a denied one each entry is admitted by itself. So a socket made in such a folder after the launch waits for the next one, a folder there that cannot be listed admits nothing, and what a command makes there it cannot rename into an admitted folder beside it, as Landlock lets nothing gain a right by a move (`EXDEV`). A read-only bind hides no socket and a guest has no mounts, so every denial is in the table. `plan` handles the right from ABI 9.
- macOS: `socket_clauses` (`macos.rs`) emits `network-outbound`, `network-bind` and `network-inbound` allows beside each write prefix's `file-write*`, and the same three as denies for each fs deny, write denials included, after the allows.
- Windows: nothing beside the list of places (`Policy`, `core/src/authority/sandbox/windows/policy.rs`). A socket in a place that is given to write is reached whatever its own permissions; that no other is, `a_socket_is_met_only_where_the_grant_writes` (`windows/tests/breakout.rs`) asks at every push.
- Tests: `a_nested_layer_or_an_added_denial_opens_no_socket` (`policy/lattice_tests.rs`), over random stacks; `a_socket_write_grant_admits_only_its_opened_file`, `written_sockets_are_lowered_onto_the_bind_roots`, `a_denied_place_admits_no_socket_and_its_siblings_do`, `a_guest_admits_no_socket_of_a_denied_place` and `guest_socket_admission_keeps_recorded_and_moved_native_exclusions` (`linux/landlock/tests.rs`); `mac_read_only_unrestricted_and_shut_fs_admit_no_unix_socket`, `mac_fs_deny_withholds_unix_sockets_after_write_allows`, `mac_net_profile_admits_no_unix_socket_but_the_resolver` (`macos.rs`).

## See also

[[internals/linux-envelope|linux-envelope]], [[internals/seatbelt-profile|seatbelt-profile]], [[design/grant|grant]].
