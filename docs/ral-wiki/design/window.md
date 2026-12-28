# A window on a run

**A window is a fold of the run's log and a sender of actions, and an accepted action is a line of that log, so a window needs nothing that only the run's process has.**

- **One thing is read.** Who lives, what is queued, what is pinned, which model and what was spent are all folded from the lines. The window asks the run nothing and holds no other account of these.
- **What no line says is a state, not a history:** the unfinished text of an answer, what an agent is doing, whether it is gone. A window that fell behind is told what is, so one that does not read costs nothing that grows.
- **What is unfinished is what no line holds**, and it is the line that ends it: the run says both in one, so a window sees no text twice, and none is missing. An answer's thoughts and prose are both unfinished until its one line comes ([[internals/session-record|session record]]).
- **No action is sent twice.** A window numbers its actions, and the line an action causes bears the number, so the answer to "was it done?" is in the log, also after a cut link.
- **Words wait for certification.** A prompt that a Stop, a recall or a close took out of the queue returns to the draft only once the line that took it is durable. Else a power cut could leave it both in the draft and with the agent. For the same reason one that still waits as the exarchate ends stays in the log, to be read when that is opened again: an app gives back only what no certified line bears.
- **A Stop belongs to its moment:** it names the job, and its stream leads to one process of the run, so one that arrives late stops nothing.
- **The end is said.** The run says that it is over; a stream that merely ends, or a far one that falls silent, is a lost link, and says nothing of the run.
- **A line without its newline is the end of the stream**, on both sides: the run obeys no cut word, and a window calls no cut line damage.

## A run and its windows

- **Each run is its own server.** The process that holds the run's lock and writes its log also listens, on a socket of the run's name; there is no daemon and no registry. The runs that live are those that answer, and what is said of each is its own greeting.
- **What carries the stream is all that differs.** The window that started a run speaks over the pipes to it, another on the same machine over the socket, one elsewhere over a program that reaches the machine, as an engine's does ([[design/places|places]]), and ends in one that copies bytes and reads none.
- **An exarchate starts in its own process**: the same binary with `--serve` and no terminal. Its first window connects over stdin and stdout, so it needs no socket. It holds no descriptor that the starting window's caller had open: on Unix that window first marks every descriptor past stderr close-on-exec. On Windows only the standard handles are unmarked, so another inheritable handle still passes. `--detach` also starts a process this way: once it is greeted it sends `--prompt` or `--file` as an ordinary message, never on the child's command line, and names the exarchate and ends when that message is certified. If the message is refused, it quits the exarchate, since nothing would come of it. A window leaves by `/detach`, by closing or by dying; `/quit` from any window ends the exarchate.
- **`exarch dissolve NAME` is a window for a moment**, and so is `d` in the `/resume` menu: it is greeted, says what `/quit` says, and waits to be told that the exarchate is over. One that is ending already greets nobody, and is waited for in the same way. Nothing is killed: one that does not greet, or has not said within 30 s that it is over, is named, and is left as it is.
- **A starting window that goes before the greeting cancels startup**: the end of its stream cancels what a signal would, and a vault that hangs is waited for on a thread that is then left behind. After the greeting, an exarchate that has received a message keeps running. Otherwise it ends with the starting window, unless `--detach` started it without a first message. The run decides this under its lock, and of one that waits for its starter's words only what was said since it began counts. Like any window, the starting window is served on a thread, so it cannot hold up the run by not reading.
- **Where no socket can be made**, the pipes need none: the exarchate still starts, its greeting says why no other window can attach, and it ends with the starting window. `--detach`, `/detach` and `/resume` are then refused, since nobody could come back to it: the first before anything of a resumed one is touched, the others once something was said to it.
- **The stream is taken aside before anything else runs**: the served process moves it off stdin and stdout, so that no child of it holds it and a guest's console, written to stdout, lands in the exarchate's `stdout.log`.
- **The starting window's keys are handed on in the environment**, never on a command line or in the stream: it has taken them out of its own, gives them to that one process, and names them to it, which takes them out again whatever its configuration now declares.
- **A start that fails is told in the starting window**: until the greeting that window reads the child's stderr, and a child that ends before its first byte on stdout ends the stream in those words.
- **The apps are windows too.** Each starts its exarchate by that same step, its own binary again with `--serve`: so the exarchate has the app's prompts, grants, folders and accounts, and its right to run a machine. The dialog's choices are flags of that command line. A folder is judged where it is opened, in the exarchate's process, and never in the window alone.
- **The past is read as the present is.** The greeting says of one line of the log how far it is written and certified, and who is open there, all read under the run's lock and also of a run that is ending. So a window hands on each line as it reads it, and holds back only the lines of an agent whose birth it has not heard certified. An agent that was closed or cut by then gets no tab, one born later gets its tab once its birth is certified, and what agents did side by side comes in the order of the log.
- **What was before a window came is only drawn.** Then the window says once what there is now, the model, the folders and the job at work, and only from there on what happens.
- **`ToWindow::Ended` is sent last, once the agents and their machine have stopped.** Whatever went wrong in the end is sent first, and a last sync that failed with it, for by then no agent may be left to say so.
- **Each window has its own size, tab, scroll and draft**; all see every line. A draft that is left goes into the prompt history of the machine where it was typed.
- **The first line of either end has the number of its shape**, which every shape can read, so that two exarchs whose lines differ refuse each other by both numbers. There is no promise between versions: a living run keeps the program it was started with.
- **On a Mac an update cuts a living exarchate off from its confined commands**: its shells run ral anew by path, find that the file there is no longer theirs, and refuse the launch ([[internals/confined-launch|confined-launch]]).
- **A dead link is noticed, though nothing closes it.** The run sends a beat to a window that it has told nothing for 5 s, and a read or a write of a link to a place that waits 20 s ends the link. That holds only once the far end has spoken, since ssh may first ask for a password, and a read's time counts only while the window reads, so one busy in an editor cuts nothing. A link that is dialled again has both from the start. A window on the run's own machine has no deadline. A beat that cannot be written also ends the serving of a window that has gone.

## When a link is lost

**A window needs no reliable stream: the log has everything that it shows, by position, and every action that was taken, by its number. So after a cut it dials again, says how far it has read, and reads on.**

- **A window on another machine waits for its exarchate, one on this machine ends with its stream.** It dials after 1, 2, 4 and then every 30 s, for as long as it is open; meanwhile it can be read, and the draft written, and no action is sent: each is answered at once, and words go back to the box. `/export`, which reads over a stream of its own, is refused. Who leaves then waits for nothing, and keeps the words that came back. A link lost before the window is first drawn ends it.
- **What was sent before the cut is taken by the time of the new greeting, or never.** The window says the number of its last action (`Rejoin::sent`). The run makes all up to that void under its lock, and only then greets (`Run::visit`), so an old connection may deliver what it held at any time. Of the new greeting the window takes the clock and the certified line; who was open and how far was written it keeps from the first, and whoever was born meanwhile is past that line. Once the window has read as far as the log stood at the new greeting, what no line bears was not taken: words go back to the box, the rest is named. It is not said why, for the run may have refused it and the reason been lost.
- **Until then the window sends no action**, and once it has, it asks for certification up to there, for words that were on their way back.
- **A run knows the windows that it has greeted in this life.** One that comes back to another life is refused (`ToWindow::Refused`) and ends: its log is the same, but not what no line says. `exarch window NAME` says the same word where it cannot reach the socket, and a run whose log cannot be read says it too.
- **Only what is said ends a window**: a refusal, another shape, a line that is whole and wrong. Silence, an end without a word and a dial in vain say nothing of the run, and are reasons to try again.
- **Each connection has a reading thread of its own, which the window starts.** The error is the last thing that a thread hands on, so by then the window knows itself how far it has read. Its wait before a dial ends with the window, and it hands on the writing end before it reads; so whoever drops the window ends the thread.
- `/quit` needs a link, for a run that was not told goes on; and after it nothing is dialled again.

## A window keeps a replica

**A window on another machine may keep the bytes of the log that it was sent in a file, which is so a beginning of the log. Opened again, it is sent only what follows.** It is `RUN.jsonl` in the folder of the sockets, kept only for a place that says `replica: true` ([[design/places|places]]). It may go at any time, and nothing is lost but the time to fetch it. It saves the link alone: the window folds all of it, and holds no less.

- **The log is the truth.** Nothing of the file is drawn before the exarchate has agreed to it. The hello says its length and hash (`Past::Prefix`), and the greeting says `agreed` if the log has so many bytes, a line ends there and the hashes are one. So far the log never changes, so it is hashed without a lock.
- **No fault is mended.** A bad disk, a torn write, a log that lost its last lines and another exarchate all fail that one comparison, and the file is emptied and filled again.
- **It has one writer,** the window that holds its lock. A second window goes without.
- **There is one position,** how far the window has folded. What was agreed is folded before the first line of the stream, and each line of the stream is appended once folded. A window that dials again neither reads the file nor empties it, but writes on.
- **Without it a window is as good, but for time.** A refused folder or a taken lock leave none; a full disk empties it, and the window goes on. A file that cannot be read whole is emptied and counts as a lost link, since to go on with the stream would leave a gap; as nothing is drawn yet, that ends the window, and the next one is sent everything.
- **It holds all that an agent read there,** pictures and closed helpers too. The file is the user's alone, in a folder that nobody else enters, nor an agent whose exarchate confines files; one begun with `dangerous`, or a helper of it, can. It goes into backups, and stays when its exarchate ends, for a resume goes on with the same log. Opening one removes those that nobody holds and nobody has written for 30 days.

## When an exarchate dissolves itself

**Once it has had no window and nothing to do for `exarchate-idle` (7 days; Synod 5 minutes), or never.** Something to do is an agent's job, a message that an agent would take up, a booked wakeup, or a command in the background of a shell.

- The window count, the test and the cut are under the run's lock (`Run::dissolve_if_idle`, `bus/run.rs`), so a window or a message either prevents the end or finds the exarchate gone. However it was told to end, no window comes to it from then on but its starter's, which is to hear why a start failed.
- A window counts from before its greeting. One who only looks, as `exarch list` does, says hello with shape 0: it is greeted and not counted, so listing prolongs nothing.
- An agent has something to do unless its owner would park (`State::is_busy` asks the owner's own `poll`), and the count starts at the last change of the run's state, which `Guard` stamps; no place that lets go of the run has to say so.
- The live agent state cannot inspect the shell: the owner records whether something runs in the background as it comes to rest, and at the deadline those that said so are asked to look again, without a model turn. Nothing waits for a silent shell, which is taken to run something: a lost network must not end a command. The carrier gives up a connection that stays silent (15 minutes at a place), and a shell that is lost runs nothing.
- So a background command of a resting agent delays the end by at most about one more idle time.
- The deadline is one of `core`'s callbacks, on a monotonic clock, asked anew until the run is over. Time asleep counts on Windows, and not on Linux or a Mac.
- **Leaving the computer may end it sooner.** A restart does, and so does a logout on Windows, and on Linux where the system ends a user's processes (`KillUserProcesses`), of which `--detach` and `/detach` warn. On a Mac a logout is not tried.

## An app's exarchates

**They end as a terminal's do: when they are told to, or by themselves.** One whose app has gone on to another conversation, has quit or was killed goes on, and stands as open in the app's list, which has those that the app began, of all its projects. Two may work at once, each with its machine, also in a folder that both share.

- **A window that is left waits until all that it sent is taken or refused**, and until words on their way back are certified, so that both come back to the box. What waits in the exarchate's queue is read there. One left before it has greeted is given up.
- **An app opens a living one over its socket and any other from its log**, under the sandbox that it had: a machine only as a machine, and under the profile that its folders were shared under, which the log says; one whose log does not say is refused, not guessed at.
- **Of two windows, what was asked is the one's that asked it** (`Window::asked`): an action is posted, the line that takes it up names the post, and a window knows its own posts. So a rewind's words return to one box, and a change of folders settles only the asking of the window that asked.
- **One that lives is not removed.** What is removed goes with its log first, then its folder; what dead ones left in their scratch is cleared before that, under the locks that a launch clears it by.
- **Once it has said that it is over, nothing in its machine writes to a folder**, since the machine has stopped; where that was not seen, it says so first, and the machine ends with the exarchate's process. On this computer the shells and all that they started have been ended; what a program put outside of its command's group is ended with it only where there is a pid namespace ([[design/sandbox-limits|sandbox-limits]]), so never under `dangerous`, which has no sandbox: a program that made a session of its own there goes on writing.
- **Its machine ends with its process, killed or not**: on Windows by a job, on a Mac within a second.
- **On a Mac it keeps what the app had when the app has quit**: the keychain item, the folder picked in the panel, and its machine, new mounts included. This was tried on macOS 27 with an ad hoc signed bundle, though not over a night's sleep or several days.
- It does not go on by itself when a provider's limit is over, as a terminal's does, since the app does not show that it will.
- One that is given up before it has greeted has done nothing, for it was given no word; its machine, if it was booting, is ended when the boot is over, without its folders.

## What plain `exarch` does

**It starts an exarchate in a process of its own and opens a window on it, as `exarch attach` opens one on another's.** There are always two processes, and one way for a window to be shown and left.

- It starts at once, on the model that the flags or the folder's last choice name, and waits for the greeting before it takes the terminal. So nothing has to wait inside a window for an exarchate that is not there yet: no message, no choice and no key. A place is reached and a machine started before the window; what goes wrong in that is told on the terminal in the child's own words, and a signal ends the wait.
- **An agent is never without a model.** Where none is known, or the last one cannot be had, there is a window without an exarchate first: `/model`, `/login`, `/providers` and `/resume` work in it, and a message waits. A pick leaves it; the exarchate starts with the pick, which is then told to it as `/model` would, since no flag says all of a tuning; and the message is back in the box, never sent by itself. What `--file` says never comes into the box, where it could be a command: it is said to the first agent there is.
- **`/resume` leaves this one for another**: Enter attaches to one that lives, and restores one that has ended, with the sandbox that it had and not this window's. That one is opened, or found fit to be restored, while the menu is up, which writes nothing; so a refusal is told there and costs nothing. Then this window is left as by `/detach`. A window of `exarch attach` takes up no other.
- `--resume`, with a window or without, means the one named, or the one used last that is fit; one that is just ending is waited for, and one that is held, damaged or not to be read is named and refused, never passed over in silence for an older. It attaches to one that lives, and refuses the flags that say how to start one: its original settings stand, and a sandbox that was asked for and is not there must not be taken for granted.
- **An exarchate to which nothing was said leaves nothing.** Its folder, its scratch and an empty project go with it, however it is left, and so does the project's choice of model where no other exarchate is left in it; one that failed to start leaves that choice. The folder of one that was killed goes with the next launch in that project, and its socket with it. A log with no words to any agent counts as nothing said, and is neither listed once dead nor resumed; one that cannot be read to its end, or whose lock is held, is kept. What every exarch shares stays: the locks, the prompt history, the models' list, the windows' `stderr.log`. So does the replica that a window elsewhere kept.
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

- **One server program for the terminal and both apps.** It would lack each app's signature, and with it the app's right to run a machine and its name in the keychain.
- **A secret beside the socket.** What may read it is what may connect.
- **Asking the kernel who connects.** That names a process, which may have passed the socket on.
- **Drawing on the server and sending the screen.** Each key would wait for the network, and the draft would die with the link.
