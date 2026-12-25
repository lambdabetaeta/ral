# Egress: a destination gate

**Guest egress is a destination policy: a TLS-opaque `CONNECT` tunnel to port 443 of the public addresses of exact allowed hostnames, resolved once on the host — and never an information-flow policy.**

- An allowed host receives whatever the guest sends it inside its own TLS connection; nothing reads, filters or bounds that content, and the gate never claims to prevent exfiltration.
- The guest's only way out is one explicit proxy, found on its own loopback at `127.0.0.1:3128`, which answers `CONNECT` and nothing else. PID 1 listens there and carries each connection to the host on a vsock stream of its own. The guest has no other interface and no route, so a connection to any other address fails at once, and nothing answers DNS.
- No command can open a vsock (seccomp refuses the family), and PID 1 dials no port but the gate's for a connection, so a command reaches the judge or nothing.
- The guest is pointed at the proxy by `HTTPS_PROXY`, with `NO_PROXY` for loopback; plain `http://`, HTTP/3, QUIC, other ports and UDP have no path out.
- Provider-side web search never crosses the gate; it is a separate policy bit.

## The judgment

A tunnel opens only if every step holds; the first failure is a refusal with an HTTP status and a reason naming the check.

- *Decode*, with no I/O: `CONNECT`, a head of at most 8 KiB, no `@` in the raw target (an authority parser accepts userinfo, so `a.example@169.254.169.254:443` would name the IP), no IP literal, port 443 only, one `Host` header agreeing with the target, which HTTP/1.0 may leave out.
- *Policy*: the lowercased name is a member of the exact host list. Wildcards, Unicode names, trailing dots and IP literals cannot be members, so every admitted name is a string an operator wrote.
- *Resolve once, on the host*, and discard every address that is not public: unspecified, loopback, private, link-local, carrier-grade NAT, documentation, benchmarking, multicast, reserved, and their IPv4-mapped forms.
- *Dial* the vetted addresses in order. The name is never resolved again, so a second answer cannot reopen DNS rebinding or host-side SSRF.
- *Record, then answer*: the admission is in the ledger before `200 Connection Established` ([[invariants/no-tunnel-opens-without-its-record|no-tunnel-opens-without-its-record]]).
- Bytes are then copied both ways unparsed, and the close is recorded with the byte count each way.

The rule is [[invariants/the-guest-reaches-only-vetted-public-addresses|the-guest-reaches-only-vetted-public-addresses]].

## An end and a loss

**A direction of a tunnel that ends is passed on as an end; a tunnel that is lost is closed whole, in one act.** A download cut short must not look complete.

- An origin's end reaches the guest's program as an end while its upload still flows, and the other way about: the gate shuts one half of its stream. A refusal is an end, so the gate waits for the guest to end too before it closes.
- A loss is a reset by the origin, a failed copy or a panic. The gate then stops reading its stream, which the guest cannot take for an end, and closes it once both directions are over; it never shuts its writes. On macOS a Unix stream refuses a sender only once its peer has closed, so after a shut write the guest would read an end and find its own writes still taken.
- The guest may read the stop of a gate as an end, so the machine ends first and its gate after it.
- Linux gives a reset's error to one call on a socket, and later reads find an end. So at the end of a download the gate also asks whether the origin's socket still has a peer.
- The guest's vsock reads a reset, or a whole close, as an end. It does refuse to send, so PID 1 asks that before it passes an end on, and resets the program's connection for a loss. Once the program has ended its own upload, the two cannot be told apart. The gate does not ask this of the guest: a program's reset ends its upload at the origin.
- On macOS a relay inside Virtualization.framework, whose source is closed, stands between the two. Whether it carries the gate's close as one act only a booted machine shows (`a cut download`, `synod/examples/guest-acceptance.rs`).
- The guest's kernel must give the end of a vsock as an end. Ubuntu's `hv_sock` before 7.0.0-28.28 gave an error where the end came with the last bytes, which PID 1 would tell as a loss, so the image takes its kernel from the updates pocket.
- OpenVMM's relay passes the host's whole close on as an end, so on Windows a loss still reads as an end, though the relay does carry each half's end apart. Telling them apart there would need a frame around the bytes.

## Residual

These limits are properties of the design, not defects.

- **An exact-name list allowlists the infrastructure behind the names.** Most allowed hosts sit on shared CDN edges, so a tunnel to one name's address can carry a TLS hello naming any other site that edge serves; seeing that name needs the interception this design refuses.
- **TLS is what well-behaved tools speak, not what the gate enforces.** Tunnelled bytes are never parsed.
- **A listed host admits its whole HTTPS surface.** The gate cannot tell a `GET` from a `POST`, so no grant of a host is read-only.
- **The ledger is telemetry, not policy.** It records each attempt and, for an admitted tunnel, the address dialled and the byte counts, which stand however the copy ended; it narrows nothing.
- **The tunnel cap protects the host process** and expresses no claim about what the guest may reach.

## Authority

`net` in a grant is a veto and names no endpoint; the destination vocabulary lives only in the host-side policy. A command under ``net: `offline`` gets a fresh network namespace, whose loopback has no proxy, and the gate still judges anything that reaches it ([[design/two-enforcers|two-enforcers]]).

A grant names no hosts, because the kernel sees addresses and never names: "only these hosts" is no fact about a process that ral can hold to. It would take a proxy beside each command, which a shell should not run, and would hold only on Linux, for port 443, and for programs that heed a proxy setting. Moving it from ral to exarch would change little, since exarch launches its commands through ral. In ral the network is on or off; which hosts may be reached is the machine's business, and a guest has one way out, where names are judged.

## Rejected

- **Four gates with local DNS and a session CA.** Answer DNS locally, accept TCP only to a minted address, and terminate TLS on a session CA so a host grant reads as a verb grant (`GET` but not `POST`). CDN co-tenancy already undermines that narrowing, and it costs a CA trusted inside every guest plus a TLS terminator and an HTTP client in the host process an adversarial guest reaches first. A parser and a resolver are a smaller trust boundary than a certificate authority.
- **One host-side verb per protocol** (`fetch-url`, then apt, pip, npm, git) and no network device. Every protocol a real toolchain speaks becomes hand-written host code, always behind what the guest's userland already speaks.
- **Per-domain consent cards.** A user trained to click "always allow" holds a control that only looks like one; a refused tunnel instead fails once, in plain language, naming the host.
- **Normalising wildcard or Unicode hostnames.** Each is a feature with its own question of what it authorises; refusing keeps the policy enumerable.
- **A private-network exception in the classifier.** It fails closed on every non-public range; reaching an internal host needs a new policy form naming an address range.
- **A hypervisor-native network device per platform** (a frame tap, a device model over guest memory). The design would differ per host, and a device model puts a parser of guest-authored memory in the host; instead the guest opens one stream for each connection, the same on every host.
- **A tun in the guest and a TCP/IP stack on the host** (`smoltcp`), its packets framed over one vsock stream. The guest writes the packets, so the host parses what an adversary wrote, only to recover the streams that the guest's kernel began with; and a broken packet stream could end nothing smaller than the machine.

## See also

- [[design/places|places]]: an engine at a place has a grant's veto and no gate.
- [[map/vm|vm]] for `netgate`: tunnel lifetime, the cap and the ledger.
- [[design/guest-machine|guest-machine]] for the machine this network belongs to.
- [[design/live-page-egress|live-page-egress]] for the one path the gate does not cover.
