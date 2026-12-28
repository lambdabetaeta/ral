# The guest reaches only vetted public addresses

**A guest connection leaves the host only as a `CONNECT` to port 443 of a host name listed exactly, dialled only to the public addresses one host-side resolution returned.**

## Why

The gate is a destination policy ([[design/egress|egress]]). It holds only if the name cannot be smuggled (userinfo, IP literal, another port or `Host`), the list cannot match more than it names, and the address dialled cannot be one the guest chose or one a second resolution would change (DNS rebinding, host-side SSRF).

## Where

- `connect::decode` (`netgate/src/connect.rs`) refuses anything but `CONNECT` within 8 KiB, an `@` in the raw target, an IP literal, a port other than 443, a repeated or disagreeing `Host`, and a missing one over HTTP/1.1.
- `NetPolicy::admits` is set membership over `Host`, whose only constructor refuses wildcards, IP literals, trailing dots and non-ASCII (`guest-abi/src/egress.rs`).
- `vet::open` resolves once and dials only the addresses `is_public` accepts, in order (`netgate/src/vet.rs`); `judge::serve` never resolves again (`netgate/src/judge.rs`).
- Nothing reaches the judge but a stream to `ports::NET`, and only PID 1 opens one (`tunnel::serve`, `ral-guest/src/tunnel.rs`): `DENY_RULES` refuses commands every socket family but Unix, internet and routing netlink (`core/src/authority/sandbox/linux/seccomp.rs`). The host's listener belongs to one machine: a socket device of its own on macOS, a socket in the private session directory on Windows, which other guests and other users cannot reach. The user's own programs could; they would gain nothing that they have not already.
- Pinned by `is_public_classifies_boundaries`, `all_private_answer_refuses_with_403_and_never_dials`, `second_address_is_tried_after_the_first_fails_and_resolve_runs_once` and `mixed_answer_dials_only_the_public_addresses_in_order` (`vet.rs`); `a_non_443_port_is_refused` and the other refusal tests in `connect.rs`; `a_refusal_reaches_the_guest_and_the_ledger` (an unlisted, a userinfo-confused and a link-local host among them; `netgate/tests/loopback.rs`); `socket_families_outside_the_grant_model_are_refused` (`seccomp/tests.rs`). In a booted guest, `the proxy is the only way out, and its port is taken` and `an offline command finds no proxy` (`synod/examples/guest-acceptance.rs`).

## See also

[[design/egress|egress]], [[invariants/no-tunnel-opens-without-its-record|no-tunnel-opens-without-its-record]], [[map/vm|vm]].
