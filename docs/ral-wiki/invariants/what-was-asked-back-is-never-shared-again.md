# What was asked back is never shared again

**A folder asked back is never shared again on the word of a list older than the asking: it is held back while the asking is unanswered, and for good unless the answer is that nothing changed.**

## Why

The user has said to stop sharing. A run can be cut between the asking and its answer, when nothing yet says what became of the folder, so whoever shares folders anew must read the asking and not only the last list.

## Where

- `ControlState::shared` leaves out every withdrawn folder and every one asked back since the last list; the line that takes an asking releases it, save where it says that the change could not be confirmed (`exarch/src/record/control.rs`). No app restores an exarchate yet, so only tests call it.
- The asking is certified before anything is done (`Agent::change_folders`, `exarch/src/agent/ground.rs`).
- Starting again in the window leaves out each folder whose withdrawal is unanswered (`kept`, `desktop/ui/js/folders.js`).
- Pinned by `what_an_asking_and_its_answer_leave_shared` (`exarch/src/record/log/tests.rs`), `a_folder_asked_back_is_not_shared_after_any_cut` (`exarch/src/host/tests/crash.rs`) and `starting again never shares a folder whose withdrawal still waits` (`desktop/ui/tests/folders_test.ts`).

## See also

[[internals/a-folder-change|a-folder-change]], [[no-outside-action-outruns-its-sync]], [[a-withdrawal-never-says-more-than-it-proves]].
