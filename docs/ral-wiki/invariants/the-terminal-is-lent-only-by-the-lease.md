# The terminal is lent only by the lease

**A child is handed the terminal only through the session's terminal lease, minted once at startup iff ral owned the foreground of its controlling terminal, and only as a group whose leader is ral's unreaped child.**

- `TerminalLease` holds the controlling terminal itself, opened by name (`ControllingTerminal`), whatever the standard streams are. It is neither `Clone` nor `Copy`, and `mint_at_startup` is its one constructor, called once while a console session is built. It mints iff `startup_foreground`: the terminal opened and ral's process group was its foreground group. A REPL gets one, and a script at a terminal, `ral s < data` and `p | ral s` too; a backgrounded `ral …&` or a ral with no controlling terminal does not, and a child shell has none. On Windows an attached console is the condition, and only its modes are preserved.
- **A lease lends only where ral's group holds no stranger**: stdin was a terminal at startup, or ral leads its group. In `p | ral s`, `p` is in ral's group; lending would put that group in the background, and if `p` then read the terminal the kernel would stop the whole job. It is a fact of startup, settled at the mint, and `Shell::group_owner`, the one place a loan is decided, applies it. `ask` lends nothing and does not need it. On Windows, which hands no foreground over, it is always true.
- A host cannot mint or forge a lease; it requests `Denied` or `Leased` access for a run, and a run reaches the lease only through `TerminalAccess::reach`, which yields a permit. Only a within-run lend (`Mooring::lend_terminal`) raises access to `ExplicitLoan`. Stdin is a separate request (`RunStdin`).
- **`ask` is admitted by the same permit**, and then only while ral is in the foreground (`TerminalPermit::foreground`, read at the call): so a captured run, exarch's every tool call, a stage and a worker neither write on the user's terminal nor take the keys typed there. It prompts on the terminal and not on stderr, which may be redirected; if the prompt cannot be written, nothing is read.
- A permit alone captures the terminal's state (`TerminalSnapshot::capture`) and restores it, through the lease's terminal and never through stdin; the handoff is `TerminalSnapshot::lend(self, leader: LeaderGroup)`, and a `LeaderGroup` borrows its leader's unreaped pin and is minted only inside `process` ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]), so the foreground never names a stranger's group.

## Why

The authority to lend the terminal is a value the session holds, not a predicate each launch re-derives from process-global state: launch paths that each infer it drift apart and hand the foreground over from a run that owns no terminal, while a path not handed the lease cannot construct the handoff. Gating on foreground ownership rather than interactivity keeps a script launched at a terminal able to foreground its own interactive children.

## Where

- `ControllingTerminal::open`, the one place `core` or `ral` opens a terminal, in `core/src/io/terminal.rs`; `TerminalLease`, `mint_at_startup`, `TerminalAccess::reach` in `core/src/process/terminal/lease.rs`; `TerminalSnapshot::lend` in `core/src/process/terminal/loan.rs`; `LeaderGroup::pinned`, `pub(in crate::process)`, in `core/src/process/group.rs`; the mint in `core/src/shell/runtime/state/construct.rs`.
- `builtin_ask` in `core/src/shell/builtins/misc.rs`, whose tests on a private terminal are in `at_the_terminal`.
- Pinned by `group_owner_gates_the_session_lease_and_preserves_stages` (`core/src/shell/runtime/state/host.rs`), `a_direct_tenants_refused_report_reaps_and_restores_modes` (`core/src/process/launch/regression_tests.rs`), `a_ral_sharing_its_group_leaves_the_terminal_to_its_peer` and its neighbours (`ral/tests/integration/cli/pipeline/terminal.rs`), and the loan tests in `core/src/process/terminal/loan/tests/unix.rs`, among them `a_refused_loan_retains_the_snapshot_until_the_child_is_reaped`.

## See also

[[decisions/260924_the-lent-terminal-returns-the-gesture|the-lent-terminal-returns-the-gesture]], [[invariants/the-terminal-returns-before-the-pumps|the-terminal-returns-before-the-pumps]], [[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]].
