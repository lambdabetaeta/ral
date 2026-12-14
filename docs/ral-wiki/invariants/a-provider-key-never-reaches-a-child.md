# A provider key never reaches a child

**exarch reads each provider key from its environment once, while single-threaded, then overwrites and unsets it and makes the process non-dumpable before any session runs.**

## Why

- `unsetenv` drops only libc's pointer; `/proc/<pid>/environ` (Linux) and `KERN_PROCARGS2` (macOS) read the launch bytes, so each value is zeroed in place before it is unset.
- A tool call is evaluated in exarch's own process, so `< /proc/self/environ` would name exarch itself; the sweep also scrubs a malformed key, which is still a live secret.
- The resolved keys live in exarch's heap, so on Linux `PR_SET_DUMPABLE` is cleared first, which hands `/proc/<pid>/{environ,mem,maps}` to root and refuses same-uid readers.
- Declared limits: the seal is Linux-only, root inside a user namespace still reads the heap, and a key saved in the vault is reachable by an unconfined session.

## Where

- `CredentialStore::resolve_and_scrub` calls `seal` (the `prctl`) and then `erase` for every variable it found, in `exarch/src/provider/credential.rs`. `Wallet::prepare` in `exarch/src/wallet.rs` calls it once, and both state that it must run while the process is single-threaded.
- Pinned in `exarch/tests/integration/credentials.rs` by `available_service_resolves_trimmed_and_scrubs`, `meta_key_is_captured_and_scrubbed`, `malformed_key_is_scrubbed_and_unavailable` and, on Linux, `resolution_seals_proc_environ`.

## See also

[[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]] (the credential files), [[design/providers|providers]].
