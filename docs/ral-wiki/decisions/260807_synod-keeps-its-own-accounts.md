---
status: active
verified_at_commit: 7dc6ce83c
verified_at_date: 2026-12-26
anchors: [AccountStore, Keychain, CredentialStore, resolve_and_scrub, refresh]
---

# A desktop product keeps its own accounts, in the computer's credential manager

**A double-clicked product asks for keys in a window and keeps them in the OS credential manager; the shared library holds the machinery, each product its policy.**

## Context

A key reaches exarch through the environment, because exarch is started from a shell by someone who has one. A double-clicked application inherits the desktop session's environment and faces someone with no `.zshrc` to export from, so no step exists in which a key could have got into it.

Two further constraints:

- A declaration made for one product must not silently govern the other.
- The environment sweep is one-shot: `resolve_and_scrub` mutates the environment, so it may run only while the process is single-threaded, and a key arriving mid-session needs another route.

## Decision

- **The environment outranks the vault, in both products.** A variable set for one run is the narrower, more deliberate act. A vault key beneath one is kept and shown as shadowed, not discarded. `AccountStore::prepare` sweeps and scrubs the environment while single-threaded, then reads the stores.
- **One vault, in the library.** `Keychain::for_app` reaches the macOS Keychain, the Windows Credential Manager or a Linux desktop's Secret Service through one `keyring` entry named `(app, account id)`, so synod's Anthropic key and exarch's are two entries, as their config directories are two directories.
- **A computer with no credential manager is told so.** `Keychain::vault` says where secrets on this computer actually land, in a sentence the window prints verbatim; the fallback is an owner-only file beside the app's state, written whole through `OwnDir` with `Visibility::Secret`.
- **Endpoints are each product's own file and hold no secrets.** Synod reads and writes `providers.ral` and exarch `config.ral` in its own config home, through the same decoder and encoder. A name or address carrying a quote is asked about, not escaped: a person typed it into a window, and a quote is a typo to raise.
- **The store records each key's layers.** An account keeps the environment key and the vault key apart, so the accounts screen says which is in force without asking the vault to draw itself.
- **One route for a product's changes.** `AccountStore` saves and forgets keys and adds and withdraws endpoints, checking everything before writing; the stores are then read anew ([[design/providers|providers]]), so a key typed into the window is on the next request of every conversation that uses it, and an endpoint removed there refuses it. Desktop products (synod and exarch-gui) build their account store from their `DesktopApp`'s `product` in `desktop/src/assistant/accounts.rs`.

## Rejected

- The vault outranking the environment: a stale vault entry would override a variable set for one run.
- Reading exarch's config file from synod: one product's declarations would govern the other.

## Consequences

- A key that came from the environment cannot be removed from the window; the screen names the variable and offers the one remedy there is, typing another key, which is kept beneath it.
- Withdrawing a declared endpoint removes the service (`undeclare`); forgetting a key leaves the service known and unbound (`forget_key`). The distinction is the user's, not an implementation detail.
- On a Mac an ad hoc signature is new with every build, so after an update the keychain asks before the new build may read a saved key. An exarchate still running the old build goes on reading it.
- exarch shares the machinery rather than being untouched by it: `prepare_provider` builds its `AccountStore` over `app::EXARCH`, and `/providers` changes keys and endpoints through it. The risk accepted is the ordinary one of a shared library, that a change made for one product must keep earning its place in the other's paths.

## Where

`AccountStore` in `exarch/src/account_store.rs`; `Keychain` in `exarch/src/provider/keychain.rs`; `CredentialStore` in `exarch/src/provider/credential.rs`; `exarch/src/provider/accounts.rs`; `load_declared` and `save_declared` in `exarch/src/config.rs`; `desktop/src/assistant/accounts.rs` and `desktop/src/window/accounts.rs`; the products' `config_file` in `synod/src/lib.rs` and `exarch-gui/src/lib.rs`. Design: [[design/providers|providers]]; the scrub: [[invariants/a-provider-key-never-reaches-a-child|a-provider-key-never-reaches-a-child]].
