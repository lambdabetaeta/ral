# AGENTS.md injection: project guidance that cannot widen the grant

**AGENTS.md files add prompt text to a Workspace section, never authority, so an untrusted repository can steer the agent's instructions but not widen its grant.**

- A repository's `AGENTS.md` lies in the agent's own writable tree, so nothing vouches for its author; it needs no trust because text grants nothing. What can widen a grant is a config file, and a project's only once approved ([[design/exarch-config-dir|exarch-config-dir]]).

## Discovery

- Files are gathered outermost first, so the most specific file is read last and its recency dominates.
- The user's global `AGENTS.md` leads, when the host names a config home ([[design/exarch-config-dir|exarch-config-dir]]).
- Then, for each root, every `AGENTS.md` along the root's work-tree chain: from the nearest directory holding a `.git` entry (file or directory, so worktrees and submodules count) down to the root. Outside a work tree, only the root's own file.
- The roots are the working directory, or each shared folder when folders are shared. A directory reached from two roots is read once.

## Placement

- One `Workspace` section, present whenever any file is found. It follows the host-specific middle of the prompt (Host, The folders, Network) and precedes Skills and Surfacing.
- It is loaded regardless of `--system`, which replaces only the persona.
- A file that is absent is skipped; any other read failure is an error.

## Who judges the read

- **On the host**, each file is a read the session's grant stack judges. A file the stack refuses is skipped with a notice, never an error: prompt text is a convenience.
- **In the VM**, the prompt is assembled on the host before the guest exists, and the host folders' files (and the config home's) are read under an empty grant stack: no grant judges those reads, so none is refused. The result is still text; the guest's authority is its own grant's.

## See also

[[design/exarch-architecture|exarch-architecture]], [[design/grant|grant]], [[map/exarch|exarch]].
