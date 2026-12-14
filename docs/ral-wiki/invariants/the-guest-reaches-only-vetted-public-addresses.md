# The guest reaches only vetted public addresses

**A guest connection leaves the host only as a `CONNECT` to port 443 of a host name listed exactly, dialled only to the public addresses one host-side resolution returned.**

## Why

The gate is a destination policy ([[design/egress|egress]]). It holds only if the name cannot be smuggled (userinfo, IP literal, another port or `Host`), the list cannot match more than it names, and the address dialled cannot be one the guest chose or one a second resolution would change (DNS rebinding, host-side SSRF).

## Where

- `connect::decode` (`netgate/src/connect.rs`) refuses anything but `CONNECT` over HTTP/1.1 within 8 KiB, an `@` in the raw target, an IP literal, a port other than 443, and a missing, repeated or disagreeing `Host`.
- `NetPolicy::admits` is set membership over `Host`, whose only constructor refuses wildcards, IP literals, trailing dots and non-ASCII (`core/src/egress.rs`).
- `vet::open` resolves once and dials only the addresses `is_public` accepts, in order (`netgate/src/vet.rs`); the worker never resolves again (`netgate/src/stack.rs`).
- Pinned by `is_public_classifies_boundaries`, `all_private_answer_refuses_with_403_and_never_dials`, `second_address_is_tried_after_the_first_fails_and_resolve_runs_once` and `mixed_answer_dials_only_the_public_addresses_in_order` (`vet.rs`); `a_non_443_port_is_refused` and the other refusal tests in `connect.rs`; `a_denied_connect_never_dials`, `the_authority_confusion_regression_is_refused_before_any_dial`, `an_allowed_host_that_resolves_to_a_link_local_address_never_dials` and `direct_traffic_to_an_arbitrary_address_never_reaches_a_worker` (`netgate/tests/loopback.rs`).

## See also

[[design/egress|egress]], [[invariants/no-tunnel-opens-without-its-record|no-tunnel-opens-without-its-record]], [[map/vm|vm]].
