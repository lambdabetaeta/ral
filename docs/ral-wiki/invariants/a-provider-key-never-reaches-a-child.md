# A provider key never reaches a child

**exarch reads each provider key from its environment once, while single-threaded, then overwrites and unsets it and makes the process non-dumpable before any session runs; the variable of a service that is declared later is hidden from every shell and its children from then on.**

## Why

- `unsetenv` drops only libc's pointer; `/proc/<pid>/environ` (Linux) and `KERN_PROCARGS2` (macOS) read the launch bytes, so each value is zeroed in place before it is unset.
- A tool call is evaluated in exarch's own process, so `< /proc/self/environ` would name exarch itself; the sweep also scrubs a malformed key, which is still a live secret. Where the declarations cannot be read, so that the names are not known, it takes every `NAME_API_KEY`.
- A service may be declared while agents work, and a process of many threads cannot unset its variable. So each reading of the declarations has the shells see it no more (`ral_core::host::withhold`), which `EnvVars` honours in a lookup, in `env` and for a child. Until it is declared it is a variable like any other, and an agent may have read it.
- The resolved keys live in exarch's heap, so on Linux `PR_SET_DUMPABLE` is cleared first, which hands `/proc/<pid>/{environ,mem,maps}` to root and refuses same-uid readers.
- Declared limits: the seal is Linux-only, root inside a user namespace still reads the heap, a key saved in the vault is reachable by an unconfined session, and on Windows a key saved with `setx` is read from the registry by any command ([[design/sandbox-limits|sandbox-limits]]).

## Where

- `CredentialStore::resolve_and_scrub` calls `ral_core::process::seal` (the `prctl`, `core/src/process/seal.rs`) and then `erase` for every variable it found, in `exarch/src/provider/credential.rs`. `AccountStore::swept` in `exarch/src/account_store.rs` calls it, once in each process that starts another program: a launch, a window, and `exarch login`, which starts a browser. They state that it must run while the process is single-threaded.
- Pinned in `exarch/tests/integration/credentials.rs` by `every_key_is_captured_trimmed_and_scrubbed` and, on Linux, `resolution_seals_proc_environ`, and in `account_store.rs` by `what_cannot_be_read_leaves_its_accounts_as_they_were` and `the_variable_of_a_service_declared_after_the_launch_is_hidden_from_shells`.

## See also

[[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]] (the credential files), [[design/providers|providers]].
