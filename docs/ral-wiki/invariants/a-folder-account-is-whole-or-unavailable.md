# A folder account is whole or unavailable

**A folder's change account is either a full walk or explicitly unavailable with a reason; a stopped walk, a refused subfolder or a special file is an error, never a shorter account.**

## Why

The account is how the user learns what the assistant changed. A silently short walk would read as "nothing changed" for what it never saw. A path that vanishes mid-walk is the one exception, and it is named as unread, never recorded as absent.

## Where

- `FolderAccount::{Kept, Unavailable { why }}` (`desktop/src/wire.rs`); `Tenure::walk` stores a failed walk as the tenure's error, shown as `Unavailable`, and the next successful walk replaces it (`desktop/src/assistant/conversation.rs`).
- `Manifest::of_folder_via` returns `Err` for a stopped walk, an unreadable subfolder, a special file and an unreadable link target, and lists vanished paths in `Manifest::unread` (`desktop/src/folder/manifest.rs`); unread prefixes suppress claims beneath them (`desktop/src/folder/changes.rs`).
- Pinned by `a_walk_stopped_partway_errs_rather_than_answering_a_short_manifest`, `a_subfolder_that_refuses_permission_fails_the_manifest` and `a_special_file_fails_the_manifest_naming_it` (`manifest.rs`), and `what_neither_walk_could_read_is_named_in_the_report` (`changes.rs`).

## See also

[[internals/a-folder-change|a-folder-change]], [[map/desktop|desktop]].
