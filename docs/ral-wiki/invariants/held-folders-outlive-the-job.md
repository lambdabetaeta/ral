# Held folders outlive the job

**On Windows what ral holds for a launch is let go only once the program's job is empty, and only then is the program's end reported.**

## Why

Windows judges a listed path by name at each access. It follows a link only where it takes the list, but a real folder or file that somebody moves to a listed name would be opened under it, so what is given stays held for the whole command too. A process that outlived the handles could rename a folder above a denied file and reach the file by its new name.

## Where

- `hold` (`core/src/authority/sandbox/windows/hold.rs`) takes the handles, none sharing deletion, before the list is made.
- `ConfinedJob` (`core/src/process/group/windows.rs`), the job of one confined program, ends what the program left running when the program ends. If Windows does not report the job empty within five seconds, ral says so and holds until ral itself ends.
- Tests (`windows/tests.rs`): `what_a_program_leaves_running_ends_with_it`, `what_is_given_stays_where_it_is`, `no_folder_above_a_denied_file_can_be_renamed`, `no_folder_above_a_denied_file_can_be_deleted`, `what_is_denied_in_a_readable_place_stays_where_it_is`, `what_a_program_gets_when_ral_is_killed`.

## See also

[[invariants/a-denys-ancestors-cannot-move|a-denys-ancestors-cannot-move]], [[internals/windows-appcontainer|windows-appcontainer]].
