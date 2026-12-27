# A window on a run

**A window is a fold of the run's log and a sender of actions, and an accepted action is a line of that log, so a window needs nothing that only the run's process has.**

- **One thing is read.** Who lives, what is queued, what is pinned, which model and what was spent are all folded from the lines. The window asks the run nothing and keeps no second copy.
- **What no line says is a state, not a history:** the unfinished text of an answer, what an agent is doing, whether it is gone. A window that fell behind is told what is, so one that does not read costs nothing that grows.
- **What is unfinished is what no line holds**, and it is the line that ends it: the run says both in one, so a window sees no text twice, and none is missing. An answer's thoughts and prose are both unfinished until its one line comes ([[internals/session-record|session record]]).
- **A repeat does nothing.** A window numbers its actions, the line an action causes bears the number, and the run drops a number that is not above the window's last. The answer to "was it done?" is in the log.
- **Words wait for certification.** A prompt that a Stop, a recall or a close took out of the queue returns to the draft only once the line that took it is durable. Else a power cut could leave it both in the draft and with the agent.
- **A Stop belongs to its moment:** it names the job, and its stream leads to one process of the run, so one that arrives late stops nothing.
- **Nothing is concluded from silence.** The run says that it is over; a stream that merely ends is a lost link.

## A run and its windows

- **Each run is its own server.** The process that holds the run's lock and writes its log also listens, on a socket of the run's name; there is no daemon and no registry. The runs that live are those that answer, and what is said of each is its own greeting.
- **What carries the stream is all that differs.** The window that founded a run speaks over the pipes to it, another on the same machine over the socket, one elsewhere over a program that reaches the machine, as an engine's does ([[design/places|places]]), and ends in one that copies bytes and reads none.
- **An exarchate is founded in a process of its own**: this binary again with `--serve`, without a terminal, whose stdin and stdout are its founder's window, so that a founder needs no socket. It holds no descriptor that its founder's caller had open: a founder marks everything past stderr close-on-exec first (Unix; on Windows only the standard handles are unmarked, so another inheritable one still passes). `--detach` is such a founder: once it is greeted it sends `--prompt` or `--file` as an ordinary message, never on the child's command line, and names the exarchate and ends when that message is certified. If the message is refused, it quits the exarchate, since nothing would come of it. A window leaves by `/detach`, by closing or by dying; `/quit` from any window ends the exarchate.
- **`exarch dissolve NAME` is a window for a moment**, and so is `d` in the `/resume` menu: it is greeted, says what `/quit` says, and waits to be told that the exarchate is over. Nothing is killed: one that does not greet, or has not said within 30 s that it is over, is named, and is left as it is.
- **A founder that goes before the greeting stops the founding**, since the end of its stream cancels what a signal would, and a vault that hangs is waited for on a thread that is then left. After the greeting, an exarchate to which something was said goes on; one to which nothing was said ends with its founder, unless `--detach` founded it without a first message. The founder is served by a thread like any window, so one that stops reading holds up nobody.
- **Where no socket can be made**, the pipes need none: the exarchate is founded all the same, its greeting says why no other window can come, and it ends with its founder. `--detach`, `/detach` and `/resume` are then refused, since nobody could come back to it: the first before anything of a resumed one is touched, the others once something was said to it.
- **The stream is taken aside before anything else runs**: the served process moves it off stdin and stdout, so that no child of it holds it and a guest's console, written to stdout, lands in the exarchate's `stdout.log`.
- **The founder's keys are handed on in the environment**, never on a command line or in the stream: it has taken them out of its own, gives them to that one process, and names them to it, which takes them out again whatever its configuration now declares.
- **A founding that fails is told in the founder's window**: until the greeting the child's stderr is the founder's to read, and a child that ends before its first byte on stdout ends the stream in those words.
- **The apps are windows too.** Each founds its exarchate by that same step, its own binary again with `--serve`: so the exarchate has the app's prompts, grants, folders and accounts, and its right to run a machine. The dialog's choices are flags of that command line. A folder is judged where it is opened, in the exarchate's process, and never in the window alone.
- **What was before a window came is only drawn.** Then the window says once what there is now, the model, the folders and the job at work, and only from there on what happens.
- **Over is said last, once the agents have ended and the machine they had has stopped**, and before it what went wrong in that, such as a machine that was not seen to stop.
- **Each window has its own size, tab, scroll and draft**; all see every line. A draft that is left goes into the prompt history of the machine where it was typed.
- **The first line of either end has the number of its shape**, which every shape can read, so that two exarchs whose lines differ refuse each other by both numbers. There is no promise between versions: a living run keeps the program it was started with.
- **A lost link ends the window, not the run.** The window says what it has not seen settled, since it cannot know whether that was done.

## When an exarchate dissolves itself

**Once it has had no window and nothing to do for `exarchate-idle` (7 days; Synod 5 minutes), or never.** Something to do is an agent's job, a message that an agent would take up, a booked wakeup, or a command in the background of a shell.

- The window count, the test and the cut are under the run's lock (`Run::dissolve_if_idle`, `bus/run.rs`), so a window or a message either prevents the end or finds the exarchate gone.
- A window counts from before its greeting. One who only looks, as `exarch list` does, says hello with shape 0: it is greeted and not counted, so listing prolongs nothing.
- An agent has something to do unless its owner would park (`State::is_busy` asks the owner's own `poll`), and the count starts at the last change of the run's state, which `Guard` stamps; no place that lets go of the run has to say so.
- The live agent state cannot inspect the shell: the owner records whether something runs in the background as it comes to rest, and at the deadline those that said so are asked to look again, without a model turn. Nothing waits for a silent shell, which is taken to run something: a lost network must not end a command. The carrier gives up a connection that stays silent (15 minutes at a place), and a shell that is lost runs nothing.
- So a background command of a resting agent delays the end by at most about one more idle time.
- The deadline is one of `core`'s callbacks, on a monotonic clock, asked anew until the run is over.

## An app's exarchates

**They end as a terminal's do: when they are told to, or by themselves.** One whose app has gone on to another conversation, has quit or was killed goes on, and stands as open in the app's list, which has those that the app began, of all its projects. Two may work at once, each with its machine, also in a folder that both share.

- **A window that is left waits until all that it sent is taken or refused**, and until words on their way back are certified, so that both come back to the box. What waits in the exarchate's queue is read there. One left before it has greeted is given up.
- **An app opens a living one over its socket and any other from its log**, under the sandbox that it had: a machine only as a machine, and under the profile that its folders were shared under, which the log says; one whose log does not say is refused, not guessed at.
- **Of two windows, what was asked is the one's that asked it** (`Window::asked`): an action is posted, the line that takes it up names the post, and a window knows its own posts. So a rewind's words return to one box, and a change of folders settles only the asking of the window that asked.
- **One that lives is not removed.** What is removed goes with its log first, then its folder; what dead ones left in their scratch is cleared before that, under the locks that a launch clears it by.
- **Once it has said that it is over, nothing in its machine writes to a folder**, since the machine has stopped; where that was not seen, it says so first, and the machine ends with the exarchate's process. On this computer the shells and all that they started have been ended; what a program put outside of its command's group is ended with it only where there is a pid namespace ([[design/sandbox-limits|sandbox-limits]]), so never under `dangerous`, which has no sandbox: a program that made a session of its own there goes on writing.
- It does not go on by itself when a provider's limit is over, as a terminal's does, since the app does not show that it will.
- One that is given up before it has greeted has done nothing, for it was given no word; its machine, if it was booting, is ended when the boot is over, without its folders.

## What plain `exarch` does

**It founds an exarchate in a process of its own and opens a window on it, as `exarch attach` opens one on another's.** There are always two processes, and one way for a window to be shown and left.

- It founds at once, on the model that the flags or the folder's last choice name, and waits for the greeting before it takes the terminal. So nothing has to wait inside a window for an exarchate that is not there yet: no message, no choice and no key. A place is reached and a machine started before the window; what goes wrong in that is told on the terminal in the child's own words, and a signal ends the wait.
- **An agent is never without a model.** Where none is known, or the last one cannot be had, there is a window without an exarchate first: `/model`, `/login`, `/providers` and `/resume` work in it, and a message waits. A pick leaves it; the exarchate is founded on the pick, which is then told to it as `/model` would, since no flag says all of a tuning; and the message is back in the box, never sent by itself. What `--file` says never comes into the box, where it could be a command: it is said to the first agent there is.
- **`/resume` leaves this one for another**: Enter attaches to one that lives, and restores one that has ended, with the sandbox that it had and not this window's. That one is opened, or found fit to be restored, while the menu is up, which writes nothing; so a refusal is told there and costs nothing. Then this window is left as by `/detach`. A window of `exarch attach` takes up no other.
- `--resume`, with a window or without, means the one named, or the one used last that is fit; one that is just ending is waited for, and one that is held or damaged is named and refused, never passed over in silence for an older. It attaches to one that lives, and refuses the flags that say how to found one: what it was founded with stands, and a sandbox that was asked for and is not there must not be taken for granted.
- **An exarchate to which nothing was said leaves nothing.** Its folder, its scratch and an empty project go with it, however it is left, and so does the project's choice of model where no other exarchate is left in it; one whose founding failed leaves that choice. The folder of one that was killed goes with the next launch in that project, and its socket with it. A log with no words to any agent counts as nothing said, and is neither listed once dead nor resumed; one that cannot be read to its end, or whose lock is held, is kept. What every exarch shares stays: the locks, the prompt history, the models' list, the windows' `stderr.log`.
- Without a terminal there is nobody to ask, so such a launch names its model or is refused.

## Who may speak

**Nothing listens on a network, and whoever reaches the socket is the user.** ssh proves who comes from afar; here the folder admits its user alone.

- The socket is a Unix socket on Windows too, in a folder of the program's own state. Unix makes the folder `0700` and the socket `0600`; Windows gives the folder a protected ACL naming the user alone, which the socket inherits and which stops what a grant over an ancestor gives. A folder that others may enter, or that another user made, is refused.
- On Windows a window reaches that computer's own exarchates alone: places are not there yet.
- An agent's command is the same user, so the folder is denied like the keys, wherever a grant confines files ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]). Without such a grant nothing tells the agent's shell from the user: [[design/sandbox-limits|sandbox-limits]].
- No window action changes a grant.
- **The accounts are read by each process from the stores of its machine, and no key is sent.** A window that changes them, or that opens one of `/model`, `/login`, `/providers` and `/limits`, tells the exarchate to read them anew, naming an account that is to be used no more; the exarchate drops that account's saved key, and all that a declared one is asked with, before it obeys the window's next word, and reads the stores on a thread of its own, since a keychain may hang. How a reading is made, and why none undoes a change, is [[design/providers|providers]]. An exarchate that another window's change does not reach learns of it at the next of the four commands used on it.
- A window on another machine has no accounts to show: keys are typed where they are kept.

## Rejected

- **A secret beside the socket.** What may read it is what may connect.
- **Asking the kernel who connects.** That names a process, which may have passed the socket on.
- **Drawing on the server and sending the screen.** Each key would wait for the network, and the draft would die with the link.
