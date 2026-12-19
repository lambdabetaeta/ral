# No program runs before ral holds its group

**A kept Linux launch through a trampoline starts no program until ral has received and verified the payload's group pidfd and answered `ACK`.** The same handover applies inside bwrap and under the guest jail. On EOF or any byte other than `ACK`, the trampoline refuses without starting the program.

## Why

ral signals a payload's group only through a pidfd it acquired while the group's identity was known, never through a number. If a program could run before ral held that pidfd, anything it forked before the handover could be outside every later kill. Holding the group first also means every later failure of the birth can kill it ([[invariants/a-failed-birth-is-reaped-before-its-request-is-released|a-failed-birth-is-reaped-before-its-request-is-released]]).

## Where

- The trampoline: `StartupReporter::hand_over_group` (`core/src/process/report.rs`) sends `group` with the pidfd, then waits for the one `ACK` byte; anything else is `GroupHandshakeFailure::Unacknowledged`. `Confined::run` (`core/src/authority/sandbox/warrant/trampoline.rs`) calls it before `start`, for a kept launch only. A surrendered (`detach`) launch sends no `group` and awaits no answer.
- The parent: `Launcher::heard` (`core/src/process/launch.rs`) takes the group (`ReportReader::group`), holds it in the child's unlanded guard, and only then answers (`ReportReader::acknowledge`). `PayloadGroup::received` admits the descriptor only if a flagged signal 0 through it succeeds; a record with no descriptor, two, or one on another tag is refused.
- Pinned by `no_program_runs_when_cancelled_before_the_group_is_handed_over`, `no_program_runs_when_cancelled_between_group_and_ack`, `no_program_runs_when_a_group_record_is_malformed`, `no_program_runs_on_eof_or_another_byte_in_place_of_ack` and `no_program_runs_after_a_refusal_before_the_handshake` (`core/src/process/launch/identity_tests.rs`).

## See also

[[invariants/a-launchs-report-is-the-trampolines-alone|a-launchs-report-is-the-trampolines-alone]], [[invariants/a-first-word-is-waited-for-under-the-scope|a-first-word-is-waited-for-under-the-scope]], [[invariants/a-group-id-is-held-until-its-last-kill|a-group-id-is-held-until-its-last-kill]], [[internals/confined-launch|confined-launch]].
