# exarch's config home: trusted because it is not the working tree

**Trusted, user-authored exarch configuration lives in the XDG config home, which no restrictive profile makes writable; exarch's own state, secrets and caches live elsewhere.**

- **Where a file lives is its trust level.** `$XDG_CONFIG_HOME/exarch/` holds only what the user writes: `config.ral`, the global `AGENTS.md` and a skills root. A config folder kept in a dotfiles repository therefore collects no key, token or history.
- **`config.ral` and `providers.ral` also set `agent-idle` and `exarchate-idle`** ([[design/window|window]]).
- **State and cache are exarch's.** The state home keeps per-project provider selection and run records, the credentials exarch holds (`credentials/`), the sockets of the runs that live ([[design/window|window]]), the network audit ledger, the model listings and the price catalog (no confined agent may write state). The cache home keeps the per-session scratch directory.
- **Resolution is shared.** Every XDG directory resolves through one function ([[invariants/an-xdg-directory-has-one-resolver|an-xdg-directory-has-one-resolver]]), and exarch writes only through held own-directories. The code is on [[map/exarch|exarch]]. Only `ral_core::own` mints ungoverned write authority, so a program's own files are written one way, and no temp directory stands in for a missing home, being a name anyone can squat.

## What the config home holds

- `config.ral` declares a custom provider's endpoint, key variable and protocol; a known provider needs no entry ([[design/providers|providers]]). It is evaluated without authority ([[invariants/config-ral-runs-without-authority|config-ral-runs-without-authority]]).
- Its `places` name the machines and containers where an engine may run, each by the program that reaches it ([[design/places|places]]). Only this file declares one, and the accounts screen, which rewrites the file, keeps them.
- Its `mcp` lists the MCP servers that `exarch login ADDRESS` saved a token for, since a vault cannot be listed; the token is in the vault alone ([[invariants/a-saved-token-is-sent-only-to-its-own-address|a-saved-token-is-sent-only-to-its-own-address]]). A login adds its address as the accounts screen adds an endpoint: the file is written whole from what it declares, so what a user's own program computes becomes the value of that moment. Where nothing changes, as at a second login or the logout of an unlisted address, the file is left alone.
- `AGENTS.md` is the user's global instructions, the outermost file of the Workspace section ([[design/agents-md-injection|agents-md-injection]]).

## The trust model

**The config home is trusted because the restrictive bundled profiles never make it writable.**

- `read-only` writes only the session scratch; `edit-only`, `confined` and `minimal` add the working directory; `reasonable` adds the git directory too. None writes under `$XDG_CONFIG_HOME`, so no deny-list entry has to be remembered.
- The protection is the profile's. `dangerous` is unrestricted, an `--extend` file can add write prefixes, and a session whose working tree lies inside the config home can write it; a `--restrict` file only narrows.
- The cover is for writes only. Most profiles read the XDG config and state homes whole so tools find their configuration, which is why the folders of the credentials and of the sockets are denied by name in a layer of their own ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]). The agent may read the rest; the global `AGENTS.md` and the skills are addressed to it.
- A repository's own `AGENTS.md` is untrusted text and widens nothing ([[design/agents-md-injection|agents-md-injection]]).

## See also

[[design/exarch-architecture|exarch-architecture]], [[design/grant|grant]].
