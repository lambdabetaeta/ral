# Configuration holds because the user wrote it, or said yes to what it says

**Two config files, the global one and a project's `.exarch/config.ral`, are written in the same words, and both hold: the global one because no restrictive profile lets an agent write it, a project's only as far as the user approved its value.**

- **What makes a file trusted is the user's yes to its value, not the folder it lies in.** So there is nothing that a project's file may not say. `$XDG_CONFIG_HOME/exarch/` holds only what the user writes: `config.ral`, the global `AGENTS.md` and a skills root, so a config folder kept in a dotfiles repository collects no key, token or history.
- **State and cache are exarch's.** The state home keeps per-project provider selection and run records, the credentials exarch holds (`credentials/`), the sockets of the runs that live ([[design/window|window]]), the network audit ledger, the model listings and the price catalog (no confined agent may write state). The cache home keeps the per-session scratch directory.
- **Resolution is shared.** Every XDG directory resolves through one function ([[invariants/an-xdg-directory-has-one-resolver|an-xdg-directory-has-one-resolver]]), and exarch writes only through held own-directories. The code is on [[map/exarch|exarch]]. Only `ral_core::own` mints ungoverned write authority, so a program's own files are written one way, and no temp directory stands in for a missing home, being a name anyone can squat.

## The words and their join

**Each file is a set of statements and all of them hold, so the join is commutative, associative and idempotent, and nothing needs a precedence.**

| said | joined | when both speak |
|---|---|---|
| `allow`, `deny` | union, as extensions join ([[design/grant\|grant]]) | a `deny` in either beats an `allow` in either |
| `providers`, `places` | union of names | the same twice is one; two different things of one name contradict, and the refusal says both |
| `agent-idle`, `exarchate-idle` | each a limit ([[design/window\|window]]) | the smaller; `never` is no limit |

- What has no such reading is not in the file: the model is the last one chosen in the folder, and `--base` is typed. A project cannot lift a global denial, nor send a global provider's name elsewhere.
- `--base` is met with the default, which is `reasonable` extended by both files. `dangerous` heeds neither file's grant.
- **The files' grant holds wherever the shells are**, resolved on that machine. In a virtual machine the base alone says what is allowed, and the files' denials carry over, but for those of files: a guest keeps no program from a file of a shared folder ([[internals/the-guest|the-guest]]). A denial that meets a shared folder therefore refuses the start, or the folder, by name, since one that was approved and does not hold is wrong; one that meets none holds by absence. Synod's global file is `providers.ral`, in the same words but for `allow` and `deny`, which it refuses.

## A project's file asks; the approved copy holds

- **The answer lives in the project's folder of exarch's state**, where no agent writes: the approved value, the text that was shown with it, and the refused value. An exarchate is made from that copy, so whoever writes the file, an agent, a pull or a clone, changes only the next question.
- **The value counts.** A comment or another order asks nothing; a removed file is asked about, or an agent could shed a `deny` by deleting it; a refused value is not asked about twice, but by `--ask`. The same text may come to say something else, by a variable that it reads: that is asked about, and told so.
- **The question comes first**, before a key is read, at a start in a terminal. Without one, and from `/resume`, nobody is asked: the copy holds and a line says that the file has another text.
- **The question tells no less than it opens:** that running and writing read, that what may be read again may be written and run again, which place a `..` leads to, and an address as it is dialled, so that no look-alike passes. What contradicts the other files, or what exarch keeps, is refused before it is asked about.
- **The global file asks nothing**, so it and its folder are denied for writing, links followed ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]).
- **An app, or a machine with `--folder`, works in several projects,** and what was approved of each folder when it was shared holds until it is taken back, a read-only one too, wherever the shells start; its `cwd` is that folder. A yes given meanwhile changes no living exarchate, and the MCP servers are those of the start.
- **There is no fence around `.exarch`.** Inside a writable working folder it adds nothing, and it does harm: on Windows programs could make no new file at the top of the project, on newer Linux not move a new folder into an old one, and an agent's `git switch` or skill-writing would fail.
- Evaluation is without authority ([[invariants/config-ral-runs-without-authority|config-ral-runs-without-authority]]).

## What exarch keeps

- What is typed into `/providers`, the apps' idle setting and the MCP servers that have a token lie in the state, and join the files as a third set of statements. So exarch writes no config file, and computed values and comments stay as written.
- The files are read when a process begins; an edit counts from the next start.

## The trust model

- The restrictive bundled profiles write at most the working and git directories and the scratch, none of them under `$XDG_CONFIG_HOME`. The protection of the global config folder does not rest on that: it is denied by name. `dangerous` is unrestricted.
- Most profiles read the XDG config and state homes whole so tools find their configuration, which is why the folders of the credentials and of the sockets are denied by name. The agent may read the rest; the global `AGENTS.md` and the skills are addressed to it.
- A repository's own `AGENTS.md` is untrusted text and widens nothing ([[design/agents-md-injection|agents-md-injection]]).

## See also

[[design/exarch-architecture|exarch-architecture]], [[design/grant|grant]].
