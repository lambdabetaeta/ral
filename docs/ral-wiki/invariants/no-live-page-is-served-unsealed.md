# On macOS no live page is served unsealed

**On macOS the live-page shell is served only while a seal exists, and a seal exists only after the webview's no-egress settings are read back and confirmed.**

## Why

A live page runs on the host, past the guest's gate. Two of the seal's settings are private WebKit API that an update can rename or drop, and without the read-back an unsealed webview would run pages as before. The rule is also a limit: off macOS no seal exists, and Windows and Linux serve the shell without one.

## Where

- `NetworkSeal(())` is constructed only in `compile_rules`, after the rule list is installed and `confirm` reads both private settings back (`desktop/src/window/seal.rs`).
- `may_serve_shell` is `try_state::<NetworkSeal>().is_some()` on macOS and `true` elsewhere; without the token `serve` answers 503 for the shell (`desktop/src/window/live.rs`).
- Not mechanically pinned: no test exercises the read-back, and the seal's sufficiency was measured on WebKit only.

## See also

[[design/live-page-egress|live-page-egress]], [[invariants/no-webview-leaves-the-app-origin|no-webview-leaves-the-app-origin]].
