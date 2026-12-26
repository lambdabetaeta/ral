# A file effect is judged or sandboxed

**Under a grant, every filesystem effect is either judged in process by the grant stack or performed by a child under the OS sandbox; there is no third path.**

## Why

`grant` evaluates its body in the caller's process and confines only the children it admits, which is sound only if nothing the body does reaches the disk unseen by both enforcers. Reads, writes, redirects, globbing, module loading and temp files walk their name and take the handle from the judgment; a bundled tool is a confined child ([[decisions/260731_bundled-tools-always-reexec|bundled-tools-always-reexec]]). Two things lie outside the grant by name: files ral touches on its own account, through `ral_core::own` ([[decisions/261022_own-files|own-files]]), and the discard device, which a redirect opens without a walk when its spelling holds no `..`.

## Where

- `GrantStack::judge` and `ReadRegion::judge` (`core/src/authority/policy/fs.rs`); `Confinement::of` (`core/src/authority/sandbox/launch.rs`).
- `clippy.toml` bans `Ungoverned::read`, `Ungoverned::region`, `Ungoverned::write` and the `std::fs` and `Path` probes; each exemption is a typed site, checked by `lint/tests/arch/sites.rs` ([[invariants/a-banned-call-is-exempt-only-at-a-typed-site|a-banned-call-is-exempt-only-at-a-typed-site]]).

## See also

[[design/two-enforcers|two-enforcers]], [[invariants/a-handle-is-used-only-as-far-as-it-was-judged|a-handle-is-used-only-as-far-as-it-was-judged]].
