# A confined command never holds the person's terminal

**On Linux and macOS ral gives a confined program the person's terminal neither as a descriptor nor through its session. Where the terminal would have been the program's own, it has a private one, whose bytes ral carries.** So what a command leaves running has nothing to read the keyboard by, and there is nothing to refuse it.

## Why

A terminal once given cannot be taken back: no call closes another process's descriptor, and job control guards a terminal only within the sessions and groups that a process may choose for itself. A list of refused calls guards one road at a time. `sudo` came to the same answer for the same threat (`use_pty`).

## How it holds

- **At one place.** A launch is spawned only as a `Connected`, which `ProgramLaunch::connect` alone makes, and which for a confined program takes the streams through `Connection::enclose`: `admit` asks the descriptor (`isatty`), not where it came from, and refuses a terminal unless the private one stands in for it. An input refused is empty; an output refused is a pipe that ral drains to the terminal. `spawn_detached` nulls the streams itself.
- **By session.** bubblewrap starts one; on macOS every confined launch is placed as `NewSession`. The trampoline takes the terminal it finds among its streams for its session's (`take_terminal`), which the kernel refuses for one that has a session, as the person's has.
- **One rule says who is lent one.** The permit goes to a command alone (`Placement::Tenant`), and a pipeline whose every stage is confined passes it on to its last stage alone (`Membership::lent_by`), a nested pipeline there to its own last. Grants only narrow, so `Shell::confines` at the pipeline answers for every stage.
- **ral reads keys only where nobody else does.** While ral carries the keys it is in front and the terminal is raw, so any other reader would lose keys to it. Hence no loan to a stage of a pipeline with a free stage in it, none to an earlier stage, and none where a pipe tells of a peer in ral's own group (`Shell::group_owner`).

## The private terminal

`Relay` and its thread (`core/src/process/terminal/private.rs`), held by the loan's `Saved`:

- It takes output from before the birth, since XNU keeps a session's leader from ending while its output waits. It shows nothing and reads no key until the program's first word: until then a key is ral's own signal, and no key meets a trampoline.
- Then ral takes the foreground, from the anchor in a pipeline, and the terminal is raw. ral hears a key as from any command alone, by its death. The anchor has the terminal again when the last stage ends, though earlier stages live, and hears the keys from there.
- One `select` (macOS does not `poll` `/dev/tty`), a queue each way, nothing that blocks. It wakes each `POLL_SLICE` to copy the size and to see whether ral is in front: a shell that stopped ral has the terminal undisturbed, and after `fg` it is made raw anew.
- `OPOST` and `ONLCR` follow the private terminal's, since a worker's lines come to the person's too. A line may then end in `\r\r\n`, which no screen shows but a recording does.
- At the end it shows what is left, at most 128 KiB, so that a leftover's flood holds nobody up. For a terminal that takes nothing it waits, as ral's own writes do, unless ral has been signalled, and then for `TEARDOWN_GRACE`.
- ral lends the last stage of a pipeline one only while the pipeline's anchor holds the person's terminal (`Placement::loan`): a shell may have taken it since the pipeline began.
- A drain that stands for a terminal is emptied and closed when its command ends, not joined to its end of file: a server left in the background would hold ral there.

## A line typed over a command's end

The relay takes keys as they come, or no Ctrl-C would be heard. What it took and the command did not read is gone from the person's terminal, and no call puts it back (Linux refuses `TIOCSTI`). So the rule is that **a line is never cut at ral's prompt: it is whole there, or it does not run**, save as under [[#What it does not hold]].

- By lines nobody can read one before its end, so the keys since the last line end are known to be unread. `UNENDED` (`core/src/io/terminal.rs`) carries them to the next prompt as text to edit, or to the next private terminal as keys. Whole lines typed ahead are dropped.
- With echo off they may be a secret, and with a control character among them they are no plain text. Then nothing is kept, and the next line entered is refused (`frontend::entered`). The minimal frontend cannot show a text to edit, and refuses too. A line that a key queued is not the person's, and is not checked.
- In raw mode the command has each key, unless the slave still holds some when it has ended: then the same rule applies. XNU has revoked the slave by then, so there a key typed between the command's last read and its end is not missed. With `less` that is under 5 ms.
- The person's terminal cannot stay in line mode instead. The private one would echo each line a second time, and turning its echo off for that races with a password prompt that does the same.

## What it does not hold

- **A line typed over the end of a script's last confined command is still cut at the parent shell's prompt**, and so is one that an unconfined program reads next: ral has no way to give the keys back.
- **ral can take a line for ended, or for read, when it is not.** A program in raw mode that reads greedily, or flushes its input as it ends, may leave the tail of a line to run. `^V^M`, and `^D` in mid-line, count as a line's end.
- **Terminals by name are the `fs` axis's** ([[design/sandbox-limits|sandbox-limits]]).
- **`kill -9` of ral during a loan leaves the person's terminal raw**, whatever the command. During an unconfined command, and before private terminals, it stayed as the command had set it. No process is left to put it back.
- Until a lone command's first word a key is ral's own, so Ctrl-\ then ends the session and not the job, as between two commands. In a pipeline the anchor hears it.
- While the person's terminal takes no output ral waits with it, in a drain that stands for it as in any write of its own. On macOS a command's end may wait too, since its output must first be read.
- Windows shares its console. A guest has no terminal, so its unprojected launch is `Direct`.
- On macOS nothing has shown it but the tests in CI; the trials by hand are to come.

## Where

- `core/src/io/child/enclosed.rs`, `core/src/authority/sandbox/launch.rs`, `core/src/authority/sandbox/warrant/trampoline.rs`, `core/src/shell/exec/pipeline/launch.rs` (`PipelineLaunch::membership`).
- Pinned by `only_a_command_alone_or_last_has_a_terminal_and_never_the_persons`, `what_a_confined_command_leaves_reads_nothing`, `a_free_pager_loses_no_key_to_a_confined_command`, `a_line_typed_over_the_end_is_never_cut` and their neighbours (`ral/tests/integration/cli/pipeline/terminal/confined.rs`), and `a_confined_program_that_is_lent_nothing_holds_no_terminal` (`core/src/io/child/tests.rs`).

## See also

[[invariants/the-terminal-is-lent-only-by-the-lease|the-terminal-is-lent-only-by-the-lease]], [[decisions/260924_the-lent-terminal-returns-the-gesture|the-lent-terminal-returns-the-gesture]], [[internals/confined-launch|confined-launch]].
