# A listed path says what ral says there

**At every place that a grant names, given or denied, the Windows list says what ral's own rules give there: writable, readable or denied.**

## Why

Windows obeys the longest listed path that covers a name, while in ral a denial beats every allowance. The longest named path that covers a name is covered by all the others that do, so ral says of it what it says of the name, and Windows takes its word.

## Where

- `Policy::new` (`core/src/authority/sandbox/windows/policy.rs`), a pure function of the held places. It gives less than ral where a write denial is spelled in a case that no allowance has; the program's image is listed readable.
- `hold` (`windows/hold.rs`) supplies the places, every name of a denied file among them.
- Tests: `the_list_says_what_the_rules_say`, `a_write_denial_in_another_case_gives_less`, `the_bytes_read_back` (`windows/policy/tests.rs`).

## See also

[[internals/windows-appcontainer|windows-appcontainer]], [[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]].
