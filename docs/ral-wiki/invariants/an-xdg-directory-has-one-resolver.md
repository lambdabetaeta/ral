# An XDG directory has one resolver

**Every XDG base directory resolves through one function: an absolute `XDG_*_HOME`, else the home joined with the Linux default, on every platform.**

## Why

A grant's `xdg-config` place and the directory ral and exarch read their own files from must be one directory; two resolvers differing on a relative override or a platform default would let the grant guard one while the program used the other. A relative override is ignored, as the XDG specification says; with no home and no absolute override the kind is unresolved, never `/`. Callers pass the lookup and the home, so a shell-scoped `HOME=` reaches it as it reaches `~`.

## Where

- `resolve_xdg_in` and `XdgKind::default_suffix` (`core/src/path/basedir.rs`), closed over their environment by `host::xdg` (`core/src/host.rs`), the `xdg:` prefix (`core/src/path/abbrev.rs`), the freeze (`core/src/authority/grant/freeze.rs`) and the toolchain defaults (`core/src/authority/grant/toolchains.rs`).
- `settings_trees` (`core/src/path/basedir.rs`) resolves none: it lists every default and override at once, with `AppData` on Windows and `Library` on macOS, the latter but for iCloud Drive (`Mobile Documents/com~apple~CloudDocs`), for a refusal that must miss none (`desktop/src/folder/grant.rs`).
- A completer resolves none itself: it asks the engine (`Probe::BaseDir`), which answers as evaluation does.
- Pinned by `resolution_follows_the_override_then_the_home_default` (`core/src/path/basedir.rs`).

## See also

[[design/capability-freeze|capability-freeze]], [[design/exarch-config-dir|exarch-config-dir]].
