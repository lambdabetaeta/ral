# The agent cannot reach what shapes its authority

**Wherever a session's filesystem access is restricted, every `--extend` and `--restrict` file with the files it `use`s, every provider credential file and each product's folder of sockets are denied in a layer of their own, a product's whole state folder with them where the session could write in it, and wherever exec is restricted a further layer excludes exarch's own binary.**

## Why

- A capability file the agent can edit is a grant the agent can rewrite; a credential file under a readable state home is a key one `cat` away; a run's socket takes whoever connects for the user ([[design/window|window]]); exarch's own binary, run in the sandbox, starts an unconfined agent.
- The host pushes these exclusions after composition, in layers of their own, so no profile can omit them, no `--extend` can widen past them, and a child's layer only narrows beneath them ([[decisions/260922_a-spawn-is-one-layer|a-spawn-is-one-layer]], [[invariants/an-exclusion-beats-every-allowance|an-exclusion-beats-every-allowance]]).
- **A log is read by an agent at most.** A resumed exarchate gets the sandbox that its log says ([[internals/resume|resume]]), so whoever writes a log grants. The profiles only read the state home, and exarch's prompt names the logs. But a session may write there: one begun in `~` or inside the state folder, or with an `--extend` that opens a part of it. An exclusion forbids reads too, so that one loses the folder whole.
- Otherwise only one directory of each product is denied, that of the sockets, so the config home's `AGENTS.md` and skills stay readable ([[design/exarch-config-dir|exarch-config-dir]]).
- All runs of a product listen in its one folder, so no agent reaches another's run. The composition of a confined stack makes the folders, before any command: on Linux a deny covers only what is there when the command starts ([[internals/holding-a-deny|holding-a-deny]]).
- On Windows the deny is one of two refusals. A confined command runs in an AppContainer, which connects only where its token may write the socket, and the folder's protected ACL names the user alone, so a grant over an ancestor does not reach it.
- A capability file is a program, and what it reads as data is not hidden: one that reads a file of the project lets the agent write what it says. So does one that `use`s a file through a link in the project.
- An exception follows from leaving an unrestricted axis unconfined: both files are editable when the stack's fs is unrestricted. Other limits: [[design/sandbox-limits|sandbox-limits]].

## Where

- `secure_host_stack_with` in `exarch/src/policy.rs` pushes `deny_layer(files)` and `deny_layer(credentials)` unless the stack's fs is unrestricted, then `self_layer(own)` unless its exec is unrestricted. With the credentials it denies the state folder of each product in which `GrantStack::writes_in` finds an allowance. `provider::credential_files` names the credential files of every product and the folders of the sockets, which `App::windows` makes (`OwnDir::secret_dir`). An engine at a place does the same for its own machine (`boot_at_place`).
- `PolicyFailure::OwnBinaryUnpinned` refuses to compose when exec is restricted and the binary is not pinned at boot.
- Pinned in `exarch/src/policy.rs` by `a_folder_that_the_project_links_to_opens_once_an_extension_says_so`, `what_an_extension_writes_leads_no_restriction`, `a_file_that_an_extension_uses_is_hidden_with_it`, `the_self_layer_excludes_only_the_supplied_binary` and `an_unpinned_reasonable_session_refuses_to_compose`; in `exarch/tests/integration/policy.rs` by `dangerous_stays_ambient_until_something_restricts_it`, `no_attenuated_profile_can_read_a_credential_file` and `only_a_restriction_of_fs_puts_its_own_file_out_of_reach`; for a session that could write a log, in `exarch/tests/integration/resume.rs` by `no_confined_agent_changes_a_log` and `the_folder_that_the_logs_are_in_is_the_one_denied` (`resolve_xdg_in` says for logs and denial alike which folder a `..` in `XDG_STATE_HOME` means); for real commands under each confining profile, in `exarch/tests/integration/window.rs` by `no_confined_command_connects_to_the_socket_of_a_run_here` and `no_confined_command_at_a_place_connects_to_the_socket_of_a_run_there`; on Windows, in `exarch/src/window/socket.rs`, by `no_confined_command_connects_to_the_socket`.

## See also

[[invariants/a-provider-key-never-reaches-a-child|a-provider-key-never-reaches-a-child]] (the in-process half), [[map/exarch/policy|policy]], [[design/grant|grant]].
