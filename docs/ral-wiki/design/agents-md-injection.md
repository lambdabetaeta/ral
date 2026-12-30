# AGENTS.md injection: project guidance that cannot widen the grant

**AGENTS.md files add prompt text to a Workspace section, never authority, so an untrusted repository can steer the agent's instructions but not widen its grant.**

- A repository's `AGENTS.md` lies in the agent's own writable tree, so nothing vouches for its author; it needs no trust because text grants nothing. What can widen a grant is a config file, and a project's only once approved ([[design/exarch-config-dir|exarch-config-dir]]).

## Discovery

- Files are gathered outermost first, so the most specific file is read last and its recency dominates.
- The user's global `AGENTS.md` leads, when the host names a config home ([[design/exarch-config-dir|exarch-config-dir]]).
- Then, for each root, every `AGENTS.md` along the root's work-tree chain: from the nearest directory holding a `.git` entry (file or directory, so worktrees and submodules count) down to the root. Outside a work tree, only the root's own file; so too, on Unix, where that `.git` entry is not the effective user's. Skills walk the same way.
- The roots are the working directory, or each shared folder when folders are shared. A directory reached from two roots is read once.

## Placement

- One `Workspace` section, present whenever any file is found. It follows the host-specific middle of the prompt (Host, The folders, Network) and precedes Skills and Surfacing.
- It is loaded regardless of `--system`, which replaces only the persona.
- A file that is absent is passed over in silence. Any other that cannot be read, such as a folder, a pipe, a link in a loop, a file past 64 MiB or one that is not UTF-8, is skipped with a notice, and the start goes on.

## Who judges the read

- **On the host**, a file under its own name is read whatever the session's grant: the user or the repository wrote it for the agent, and its text allows nothing. So an agent is given a repository's upper `AGENTS.md`, and the user's own under `minimal`, though it may read neither itself. Where the walk met a link, the session's grant stack judges the read, the user's own global file included; what it refuses is skipped with a notice. Skills are read under the stack alone.
- **In the VM**, the prompt is assembled on the host before the guest exists, so no grant of the guest's judges these reads. A file under its own name is read, in a shared folder and in the folders of its repository above it. Where the walk to it met a link, at the file or in a folder on the way, it is read only if it lies in a shared folder, and else skipped with a notice. It is the object held for reading that is judged, against the places where the folders were admitted; those are not looked up again, so a link put in a folder's place afterwards gives the prompt nothing ([[invariants/grants-judge-objects|grants-judge-objects]]).
  - A second name of a file (a hard link) is a file under its own name, as under a grant's allowance.
  - The user's own global file may be a link to anywhere. If the way leads through a link that lies in a shared folder, an agent may have laid that one, so the file must lie in a shared folder too.
  - A `--system` file is read wherever it leads: the user named it.

## See also

[[design/exarch-architecture|exarch-architecture]], [[design/grant|grant]], [[map/exarch|exarch]].
