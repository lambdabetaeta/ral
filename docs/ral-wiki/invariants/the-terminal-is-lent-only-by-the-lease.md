# The terminal is lent only by the lease

**A child is handed the terminal only through the session's terminal lease, minted once at startup iff ral owned the foreground, and only as a group whose leader is ral's unreaped child.**

- `TerminalLease` is sealed (`_seal: ()`), neither `Clone` nor `Copy`, and has one constructor, `mint_at_startup`, called once while the session is built. It mints iff `startup_foreground`, that is, ral's process group owned the terminal's foreground at startup: an interactive REPL or a script launched at a terminal gets one, a piped `ral -c` or a backgrounded `ral …&` does not. A child shell has none. On Windows, console attachment is the mint condition and only console modes are preserved.
- A host cannot mint or forge a lease; it requests `Denied` or `Leased` access for a run, and a run reaches the lease only through `TerminalAccess::reach`, which yields a permit. Only a within-run lend (`Mooring::lend_terminal`) raises access to `ExplicitLoan`. Stdin is a separate request (`RunStdin`): a piped `ral -c` is `Denied` yet reads its pipe.
- A permit alone captures the terminal's state (`PreparedTerminalLoan::capture`); the handoff is `PreparedTerminalLoan::lend(self, leader: LeaderGroup)`, and a `LeaderGroup` borrows its leader's unreaped pin and is minted only inside `process` ([[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]]), so the foreground never names a stranger's group.

## Why

The authority to lend the terminal is a value the session holds, not a predicate each launch re-derives from process-global state: launch paths that each infer it drift apart and hand the foreground over from a run that owns no terminal, while a path not handed the lease cannot construct the handoff. Gating on foreground ownership rather than interactivity keeps a script launched at a terminal able to foreground its own interactive children.

## Where

- `TerminalLease`, `mint_at_startup`, `TerminalAccess::reach` in `core/src/process/terminal/lease.rs`; `PreparedTerminalLoan::lend` in `core/src/process/terminal/loan.rs`; `LeaderGroup::pinned`, `pub(in crate::process)`, in `core/src/process/group.rs`; the mint in `core/src/shell/runtime/state/construct.rs`.
- Pinned by `group_owner_gates_the_session_lease_and_preserves_stages` (`core/src/shell/runtime/state/host.rs`), `a_direct_tenants_refused_report_reaps_and_restores_modes` (`core/src/process/launch/regression_tests.rs`) and the loan tests in `core/src/process/terminal/loan/tests/unix.rs`, among them `a_refused_handoff_keeps_modes_guarded_until_after_the_child_is_reaped`.

## See also

[[decisions/260924_the-lent-terminal-returns-the-gesture|the-lent-terminal-returns-the-gesture]], [[invariants/the-terminal-returns-before-the-pumps|the-terminal-returns-before-the-pumps]], [[decisions/260903_ral-does-not-suspend|ral-does-not-suspend]].
