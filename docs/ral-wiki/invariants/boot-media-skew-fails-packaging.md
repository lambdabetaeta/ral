# Boot media skew fails packaging

**Boot media whose recorded boot contract or protocol version differs from the host being packaged is refused at bundle time, never discovered at boot; any change to the guest ABI bumps the contract.**

## Why

A guest refuses a command line carrying a `ral.` key it does not know, so a skewed boot shows only as a boot timeout; a stale engine refuses the host's attach. The host cannot ask a guest which keys it knows, because the channel opens only after the guest has read them. The only moment to compare the two ends is before media and host are packaged together.

## Where

- `media-manifest` compiles `guest_abi::boot::CONTRACT` and `ral_core::protocol::PROTOCOL_VERSION` into `boot-manifest.txt` (`manifest::lines`, `BOOT_KEY`, `PROTO_KEY` in `vm-image/build-tools/src/manifest.rs`; run by `vm-image/build-boot.sh`). The numbers are compiled, never read from source text.
- `check-media` refuses a mismatch, a missing line or a non-numeric one (`manifest::check`), and present media without a readable manifest (`manifest::read`); absent media is left to the bundler, so `cargo check` and tests need no image. It is the `beforeBuildCommand` of `synod/tauri.bundle.conf.json` and `exarch-gui/tauri.bundle.conf.json`.
- Pinned by `a_version_other_than_the_hosts_is_refused` and `a_missing_or_malformed_line_is_refused` (`manifest.rs`).
- The bump itself is not mechanically enforced: the `guest-abi/src/lib.rs` header lists what bumps `CONTRACT` (`boot`, `codec`, `init`, `layout`, `packet`, `mounts`, the frames of `tunnel`, and the vsock ports but `CONTROL`), and a change made without a bump leaves both ends claiming one contract.

## See also

[[design/guest-machine|guest-machine]], [[decisions/261027_the-vm-crates-are-layered|the-vm-crates-are-layered]], [[map/vm|vm]].
