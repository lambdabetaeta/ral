# An exchange that nobody asked for has no powers

**While exarch's own question to a quiesced agent (one that has finished, or was stopped) is open, the agent's commands compute and enquire of `exarch-context`, and can do nothing else.**

## Why

Nobody has asked for anything, and nobody is there to see what is done. A sentence that asks the model for restraint is no bound, nor is a limit on requests: a batch may hold any number of commands, and the prompt that was stopped before the rest may still ask for work. So the exchange has no authority to misuse.

## Where

- `Agent::ral` asks for a run aside (`Run::aside`, `exarch/src/agent/shell.rs`). `Shell::run_under` makes it on a sibling shell, before the source is compiled: under `Grant::deny_all`, with no name or handler of the session's and no room for a worker (`core/src/shell/run.rs`). So nothing is run or written, nothing is read but the environment and the few system files that no grant withholds (`/etc/passwd`), no directory changes, and no worker is started, cancelled or claimed; no worker's end can come back as a post and open an exchange with full powers.
- `Dispatch::enquire` answers the family of `exarch-context` and refuses the others, so nothing is started, sent, scheduled or pinned (`exarch/src/agent/enquiry.rs`).
- A card (`exarch-surface`) still reaches the rail: it is words on a screen, as a reply is.
- Whoever comes cuts the exchange (`LiveAgent::arrived`), and what they ask runs with the session's powers and names, which the runs aside have not touched.
- The provider's own web search stays on offer: the tools stand at the head of the cached prefix, and to withdraw one would lose the cache that the question is there to use.
- Tests: `both_carriers_run_aside_without_powers_names_or_workers` (`core/src/carrier/socket/serve/tests.rs`); `a_quiesced_agent_can_only_enquire_of_its_context` and `a_person_who_comes_meanwhile_cuts_it_and_is_answered_with_every_power` (`exarch/src/agent/main_loop/tests.rs`).

## See also

[[internals/context-fold|context-fold]], [[design/engine-protocol|engine-protocol]], [[design/grant|grant]].
