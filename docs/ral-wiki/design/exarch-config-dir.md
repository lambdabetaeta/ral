# Configuration holds because the user wrote it, or said yes to what it says

**Two config files, the global one and a project's `.exarch/config.ral`, are written in the same words, and both hold: the global one because no restrictive profile lets an agent write it, a project's only as far as the user approved its value.**

- **What makes a file trusted is the user's yes to its value, not the folder it lies in.** So there is nothing that a project's file may not say. `$XDG_CONFIG_HOME/exarch/` holds only what the user writes: `config.ral`, the global `AGENTS.md` and a skills root, so a config folder kept in a dotfiles repository collects no key, token or history.
- **State and cache are exarch's.** The state home keeps per-project provider selection and exarchate records, the credentials exarch holds (`credentials/`), the sockets of the exarchates that live ([[design/window|window]]), the disks and sockets of machines that run ([[design/guest-machine|guest-machine]]), the network audit ledger, the model listings and the price catalog (no confined agent may write state). The cache home keeps the per-session scratch directory.
- **Resolution is shared.** Every XDG directory resolves through one function ([[invariants/an-xdg-directory-has-one-resolver|an-xdg-directory-has-one-resolver]]), and exarch writes only through held own-directories. The code is on [[map/exarch|exarch]]. Only `ral_core::own` mints ungoverned write authority, so a program's own files are written one way, and no temp directory stands in for a missing home, being a name anyone can squat.

## The words and their join

**Each file is a set of statements and all of them hold, so the join is commutative, associative and idempotent, and nothing needs a precedence.**

| said | joined | when both speak |
|---|---|---|
| `allow`, `deny` | union, as extensions join ([[design/grant\|grant]]) | a `deny` in either beats an `allow` in either |
| `providers`, `places` | union of names | the same twice is one; two different things of one name contradict, and so do two providers whose names give one key variable for two addresses; the refusal says both |
| `agent-idle`, `exarchate-idle` | each a limit ([[design/window\|window]]) | the smaller; `never` is no limit |

- What has no such reading is not in the file: the model is the last one chosen in the folder, and `--base` is typed. A project cannot lift a global denial, nor send a global provider's name elsewhere.
- `--base` is met with the default, which is `reasonable` extended by both files. `dangerous` heeds neither file's grant.
- **The files' grant holds wherever the shells are**, resolved on that machine. In a virtual machine the base alone says what is allowed, and the files' denials carry over, but for those of files: a guest keeps no program from a file of a shared folder ([[internals/the-guest|the-guest]]). A denial that meets a shared folder therefore refuses the start, or the folder, by name, since one that was approved and does not hold is wrong; one that meets none holds by absence. A denial of a place in the scratch refuses every machine, whose programs reach all of theirs. Synod's global file is `providers.ral`, in the same words but for `allow` and `deny`, which it refuses.

## A project's file asks; the approved copy holds

- **The answer lives in the project's folder of exarch's state**, where no agent writes: the approved value, the text that was shown with it, and the refused value. An exarchate is made from that copy, so whoever writes the file, an agent, a pull or a clone, changes only the next question.
- **The value counts.** A comment or another order asks nothing; a removed file is asked about, or an agent could shed a `deny` by deleting it; a refused value is not asked about twice, but by `--ask`. The same text may come to say something else, by a variable that it reads: that is asked about, and told so.
- **The question comes first**, before a key is read, at a start in a terminal. Without one, and from `/resume`, nobody is asked: the copy holds and a line says that the file has another text.
- **The question tells no less than it opens:** that running and writing read, that what may be read again may be written and run again, which place a `..` leads to, and an address as it is dialled, so that no look-alike passes. What contradicts the other files, or what exarch keeps, is refused before it is asked about.
- **The global file asks nothing**, so it and its folder are denied for writing, links followed ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]).
- **An app, or a machine with `--folder`, works in several projects,** and what was approved of each folder when it was shared holds until it is taken back, a read-only one too, wherever the shells start; its `cwd` is that folder. A yes given meanwhile changes no living exarchate, and the MCP servers are those of the start.
- **There is no fence around `.exarch`.** Inside a writable working folder it adds nothing, and it does harm: on Windows programs could make no new file at the top of the project, on newer Linux not move a new folder into an old one, and an agent's `git switch` or skill-writing would fail.
- Evaluation is without authority ([[invariants/config-ral-runs-without-authority|config-ral-runs-without-authority]]).

## An agent asks for a change

**An agent proposes the whole new text of one of the two files (`exarch-config`), exarch says what differs, and the person's yes writes exactly the text that he saw.**

- **exarch's words come from the values**, never from the agent: what was approved of the file against what would be, and beside that what this exarchate has if it is older. The agent's words stand apart, as its rationale. In the global file a `cwd` is told as the folder of whatever project one starts in.
- **What is on the screen is what is written.** The lines shown are those that differ from the approved text, not from the file, which an agent may write: a file that holds a third text refuses the proposal, since that text would go unseen. The proposal is one row of the log (`Proposed`), one for each agent, a later one in place of the last. At the yes it is weighed anew under the lock that a start takes to keep an answer, and must come out the same, or nothing is written: so a change of that file, of its approved copy or of what this exarchate has of it voids it. So does another place: a proposal names its file, and an exarchate that is resumed in another folder, since its own is gone, writes nothing there. The words tell what that file allows and forbids, and not what the other file leaves of it; under a base narrower than the default they add that it counts only where the base allows it too. A text that does not show whole on a screen is refused when it is proposed, as is one that contradicts what else holds.
- **A yes is claimed by its line, carried out, then answered by a second line.** The first ends the proposal and queues an answer that nobody takes up yet; a void yes writes neither and changes nothing. Then the new grant is made, so that nothing is written that cannot hold; the file is written, then the approved copy; the recipe gets the grant. The second line puts what came of it in the place of that answer, unless a clear or a close has taken the post. A no is one line. So an agent hears the answer also after a restart or a replaced shell, and one whose yes was never confirmed is told just that. No grant is copied into the log: the files, and what the exarchate has of them (`AccountStore::stated`), are the record of what they say. The yes's line is not certified before the write, so that the grant waits for no sync: only a power loss at that moment can leave the files changed and the question standing, and a second yes is then told that the file is another since.
- **No link is written through in a project,** since an agent could have laid one there (`OwnDir`). His own global file may be a link, and is written through it.
- **The global file is not asked about again,** so a proposed text for it runs without a single command, `env` and `cwd` too, and holds no `~` and no `xdg:`: it cannot say one thing here and another elsewhere.
- **Who may ask:** one that answers to the person, may read the file itself, since the log shows its text, and has its shells on this computer, in an exarchate that a window can come to. A helper tells its parent; so events never bring a question ([[design/mcp|mcp]]).

## A living grant

**ral judges and confines each command as it starts, by its shell's grant stack, so a new grant needs no new shell.**

- `IdentityTransport::lay` puts the new ceiling below a shell and its recorded narrowings above it, as a fresh one is made: a living agent and a resumed one have the same grant, for one function lays both. No copy of an old ceiling is left in the narrowings, so after a yes a helper has what one born that day with its narrowing would have ([[design/authority-tables|authority-tables]]): a yes to a program reaches it, unless its narrowing lists programs without it. It is asked before each request and each command; a shell that lies on that ceiling already is left alone, which the stacks themselves say, so there is no number to keep. If it fails, the command is refused.
- A `deny` holds as soon as an allowance does. What is under way goes on as it began: a call with all its commands, a worker until it ends or `/clear` ends it.
- An agent is told of its grant where that is news to its prompt, or to what it was told last; so once, and again where a rewind took that away. The provider's search and the MCP servers follow the same yes, and with them each agent that listens, for which it is asked at every look; the idle times wait for the next start.
- **Where an agent could write before, a link may be its own.** An approved copy keeps where the ones before it let an agent write (`CapabilityFile::before`), and a grant that is reached through a link there is refused, at a yes and at a start alike. Of the global file only this exarchate's own changes are known.

## What exarch keeps

- What is typed into `/providers`, the apps' idle setting and the MCP servers that have a token lie in the state, and join the files as a third set of statements. So exarch writes no config file, and computed values and comments stay as written.
- What an agent gives the user lies in the folder of its exarchate, whole or not at all, and goes with it.
- **In a folder of the user's, an app writes only at Save**: into Downloads, whose place the system tells, under a name that nothing has. On macOS and Windows it is marked as come from elsewhere, where the disk holds such marks. There is no dialog: the place chosen could lie in a folder that an agent may change, and a dialog has to replace files.
- The files are read when a process begins; an edit counts from the next start. A window alone reads them again, whenever it opens `/login` or `/providers`, so that a provider that a yes has added can be given its key there. An exarchate that lives, or a window, reads a file or a proposed text for five seconds at most; at a start nothing but the person's own interrupt stops one that has no end, since a timer is a thread, and there may be none before the keys are out of the environment. Its memory has no bound.

## The trust model

- The restrictive bundled profiles write at most the working and git directories and the scratch, none of them under `$XDG_CONFIG_HOME`. The protection of the global config folder does not rest on that: it is denied by name. `dangerous` is unrestricted.
- Most profiles read the XDG config and state homes whole so tools find their configuration, which is why the folders of the credentials, of the sockets and of machines are denied by name. The agent may read the rest; the global `AGENTS.md` and the skills are addressed to it.
- A repository's own `AGENTS.md` is untrusted text and widens nothing ([[design/agents-md-injection|agents-md-injection]]).

## See also

[[design/exarch-architecture|exarch-architecture]], [[design/grant|grant]].
