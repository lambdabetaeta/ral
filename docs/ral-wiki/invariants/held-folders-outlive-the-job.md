# Held folders outlive the job

**On Windows what ral holds for a launch is let go only once every process in the program's job is seen to have ended.** The program's end is reported after that, or, where it cannot be seen within five seconds, with a warning and everything still held.

## Why

Windows judges a listed path by name at each access. It follows a link only where it takes the list, but a real folder or file that somebody moves to a listed name would be opened under it, so what is given stays held for the whole command too. A process that outlived the handles could rename a folder above a denied file and reach the file by its new name.

That a process has ended is told [by its own handle alone](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-terminateprocess). `TerminateJobObject` takes the members out of the job's count and its list at once, while they still run with their files open ([seen on build 26200](https://learn.microsoft.com/en-us/answers/questions/6040541/supported-barrier-for-inherited-job-processes-afte)), and then nothing finds them to wait for. The gap is of milliseconds, a hundred or so at most in what others have measured.

## When the test fails

`what_a_program_leaves_running_ends_with_it` renames a given folder as soon as the program's end is told. It once failed there now and then, for ral waited on the count after `TerminateJobObject`; the same commit passed on the next run. The error says who is in the way:

- **5, access denied:** somebody has a file open below the folder. A process that is still ending is one; if `a_job_says_that_all_have_ended_only_once_they_have` passes, look for another, such as Windows' own sandbox component or a scanner. `NtQueryInformationFile` with `FileProcessIdsUsingFileInformation` names the processes that hold a file.
- **32, sharing violation:** ral itself still holds the folder, since none of its handles shares deletion.

A retry or a sleep in the test would hide either.

## Where

- `hold` (`core/src/authority/sandbox/windows/hold.rs`) takes the handles, none sharing deletion, before the list is made.
- `ConfinedJob` (`core/src/process/group/windows.rs`), the job of one confined program, ends what the program left running when the program ends. If that is not seen to be over in time, ral holds until ral itself ends.
- `Job::kill` ends each member by its own handle and looks again until it finds none that is new. `Job::end_within` then waits on those handles, and does both again until the job counts no member: one born meanwhile stays counted.
- `Job::kill` is the one way ral ends a job's members, a cancelled pipeline's too, since this job is nested in that one and would lose its count with it. It falls back on `TerminateJobObject` only where the members cannot all be listed and opened.
- Not covered, for both are out of the count while they still end: a member that the program ended through a job of its own, and one that it shut to ral before a cancellation came.
- Tests: `a_job_says_that_all_have_ended_only_once_they_have` (`group/windows.rs`); in `windows/tests.rs` `what_a_program_leaves_running_ends_with_it`, `what_is_given_stays_where_it_is`, `no_folder_above_a_denied_file_can_be_renamed`, `no_folder_above_a_denied_file_can_be_deleted`, `what_is_denied_in_a_readable_place_stays_where_it_is`, `what_a_program_gets_when_ral_is_killed`.

## See also

[[invariants/a-denys-ancestors-cannot-move|a-denys-ancestors-cannot-move]], [[internals/windows-appcontainer|windows-appcontainer]].
