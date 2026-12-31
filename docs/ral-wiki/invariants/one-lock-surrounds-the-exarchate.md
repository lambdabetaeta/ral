# One lock surrounds the exarchate

**One mutex holds the exarchate's log and the volatile state beside it, only its guard reaches them, and a panic under it ends the whole exarchate.**

- The exarchate's lock is a leaf but for the failure latch and `Live` (`exarch/src/exarchate/live.rs`), which take no other lock. A waiter of `Live` may take a lock of its own under it, whose holder then never takes `Live`'s.
- Whoever holds the board's lock (`exarch/src/board.rs`) may take the exarchate's, never the other way: a post is written, and then the line that names it. So nothing that holds a `Guard` touches the board, and a Stop waits for no post.
- A line is written under the lock. A sync, engine work, provider work and a join never run under it.
- Nothing that relocks is dropped under it: no `AgentMailbox`, `OfferedItems` or `NameReservation`, nor the signal guard, which joins a thread that may be waiting for the lock.
- A closure run under it (an `inspect`, a `survey`, an admission, the rows of an operation) never calls back into `exarchate`.
- A borrow that mutates marks the guard changed, and dropping or waiting on a marked guard wakes every waiter; nothing notifies by hand.
- A cancellation a parked owner must see is made under the lock, or followed by `Exarchate::wake`.
- Owners share one condvar, so an owner writes its own marks only when they change.
- A birth writes its line and installs the newborn's live state in one critical section.
- The exarchate removes an agent’s live state and cancels its home in the same critical section. Missing live state means everything under that agent is stopping, so a cut need cancel only roots that still have live state.
- The exarchate has ended when its root scope is cancelled; there is no flag. A writer failure cancels that scope too, so the failure is asked for first, and is told as one.

## Why

One lock makes an agent's mail, its live state and every cross-agent decision one state, read and stepped together without lock ordering. It guards a file and the state that restates it, so after a panic inside it no root can be trusted.

## Where

- `Exarchate`, `State` and `Guard` (`exarch/src/exarchate/state.rs`): the state is private to the module, `Exarchate::lock` takes it with `lock_strict`, and `Guard`'s drop latches the failure, cancelling the root scope, before it unlocks. `Exarchate::unseat` alone takes the lock ignoring poison, so that a dead exarchate still releases anyone waiting on live state. `Guard::living` is the one look-up of a living agent, on which `Guard::live_agent` rests, and `Guard::cut` the one way a root is cut.
- The owner's loop: `poll` and `AgentMailbox::wait` (`exarch/src/exarchate/mailbox/next.rs`). Each other operation locks once (`exarch/src/exarchate/mailbox/{ops,decision}.rs`).
- Tests: `a_panic_under_the_exarchate_lock_ends_every_root_without_appending` (`exarch/src/exarchate/mailbox/tests/acceptance.rs`), `settled_owners_stay_parked_without_waking_each_other` (`exarch/src/exarchate/mailbox/tests/wakeups.rs`), `a_newborn_is_closed_by_its_parents_close_clear_or_rebind` (`exarch/src/exarchate/mailbox/tests/acceptance.rs`), and there too the test `live_agent_state_is_removed_only_once_its_home_is_cancelled`.
- The nesting, drop and callback rules are not mechanically enforced: a review rule.

## See also

[[poison-is-ignored-unless-the-lock-restates-the-outside]], [[no-outside-action-outruns-its-sync]], [[a-writer-failure-cuts-the-exarchate|a writer failure cuts the exarchate]], [[internals/session-record|session-record]].
