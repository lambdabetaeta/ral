# A window on a run

**A window is a fold of the run's log and a sender of acts, and an act is a line of that log, so a window needs nothing that only the run's process has.**

- **One thing is read.** Who lives, what is queued, what is pinned, which model and what was spent are all folded from the lines. The window asks the run nothing and keeps no second copy.
- **What no line says is a state, not a history:** the unfinished text of an answer, what an agent is doing, whether it is gone. A window that fell behind is told what is, so one that does not read costs nothing that grows.
- **What is unfinished is what no line holds**, and it is the line that ends it: the run says both in one, so a window sees no text twice, and none is missing. An answer's thoughts and prose are both unfinished until its one line comes ([[internals/session-record|session record]]).
- **A repeat does nothing.** A window numbers its acts, the line an act causes bears the number, and the run drops a number that is not above the window's last. The answer to "was it done?" is in the log.
- **Words wait for certification.** A prompt that a Stop, a recall or a close took out of the queue returns to the draft only once the line that took it is durable. Else a power cut could leave it both in the draft and with the agent.
- **A Stop belongs to its moment:** it names the job, and its stream leads to one process of the run, so one that arrives late stops nothing.
- **Nothing is concluded from silence.** The run says that it is over; a stream that merely ends is a lost link.

## A run and its windows

- **Each run is its own server.** The process that holds the run's lock and writes its log also listens, on a socket of the run's name; there is no daemon and no registry. The runs that live are those that answer, and what is said of each is its own greeting.
- **What carries the stream is all that differs.** The window of the run's own process speaks over two pipes, one on the same machine over the socket, one elsewhere over a program that reaches the machine, as an engine's does ([[design/places|places]]), and ends in one that copies bytes and reads none.
- **An exarchate can be founded in a process of its own**: this binary again with `--serve`, without a terminal, whose stdin and stdout are its founder's window, so a founder says its first message before there is anything to connect to. `--detach` is such a founder: once it is greeted it sends `--prompt` or `--file` as an ordinary message, never on the child's command line, and names the exarchate and ends when that message is certified. If the message is refused, it quits the exarchate, since nothing would come of it. A window leaves by `/detach`, by closing or by dying; `/quit` from any window ends the exarchate. One begun in a terminal can be attached to as well, and ends with that terminal.
- **A founder that goes before the greeting stops the founding**, since the end of its stream cancels what a signal would. After the greeting, an exarchate to which something was said goes on; one to which nothing was said ends with its founder, unless `--detach` founded it without a first message. The founder is served by a thread like any window, so one that stops reading holds up nobody.
- **Where no socket can be made**, the pipes need none: the exarchate is founded all the same, its greeting says why no other window can come, and it ends with its founder. `--detach` is then refused, since nobody could come to it, before anything of a resumed one is touched.
- **The stream is taken aside before anything else runs**: the served process moves it off stdin and stdout, so that no child of it holds it and a guest's console, written to stdout, lands in the exarchate's `stdout.log`.
- **The founder's keys are handed on in the environment**, never on a command line or in the stream: it has taken them out of its own, gives them to that one process, and names them to it, which takes them out again whatever its configuration now declares.
- **A founding that fails is told in the founder's window**: until the greeting the child's stderr is the founder's to read, and a child that ends before its first byte on stdout ends the stream in those words.
- **The desktop is a window that also hosts.** What it draws and what it asks of the agents go through the window alone. A change of folders is asked through the window like any command; the folders and the machine stay with the run's process, which judges and makes it: a window elsewhere could not admit a folder that is here.
- **Each window has its own size, tab, scroll and draft**; all see every line. A draft that is left goes into the prompt history of the machine where it was typed.
- **The first line of either end has the number of its shape**, which every shape can read, so that two exarchs whose lines differ refuse each other by both numbers. There is no promise between versions: a living run keeps the program it was started with.
- **A lost link ends the window, not the run.** The window says what it has not seen settled, since it cannot know whether that was done.

## Before there is a run

**An agent begins with its run, so there is never an agent without a model; a window can be there first.**

- `exarch` opens its window with nobody in it, and the first message begins the run, on the model chosen by then. The run's folder is made before, and goes if nothing is said: only a run that has begun has a log, a socket or a place in a list.
- The choice is the window's until then, and so are the accounts: `/model`, `/login` and `/providers` work as in a session. What is about a conversation has none yet to be about.
- **A message that finds no model waits, and is given back once one is chosen**; it is never sent by itself. The provider is built when the message is sent, since the account may have gone meanwhile. One that cannot be built stays chosen, for the cause may pass, unless its account is gone.
- A place or a machine is reached for the first message, not for the window: an engine there does not wait for ever to be spoken to. **If the run does not begin, whatever the reason, he has the message back**, with what he typed meanwhile after it; the window goes on while he waits, and Ctrl-C ends the wait. Once there is a log the words are in it, and are not to be sent again.
- **An earlier exarchate is taken up from there too.** `/resume` lists those of the folder by their first message. Attaching to one that lives and resuming one that has ended is one act, for either way what was said is there and waits. A refusal is told in the menu, and claiming writes nothing, so it costs nothing to try. A window that has its exarchate keeps it: its process hosts one.
- **An exarch to which nothing was said leaves nothing.** Its folder, its scratch and an empty project go with it, however it is left, and what was written in the folder is told on the screen. The folder of one that was killed goes with the next launch in that project. A log with no words to any agent counts as nothing said, and is neither listed once dead nor resumed; one that cannot be read to its end, or whose lock is held, is kept. What every exarch shares stays: the locks, the prompt history, the models' list.
- Without a terminal there is nobody to ask, so such a launch names its model or is refused.

## Who may speak

**Nothing listens on a network, and whoever reaches the socket is the user.** ssh proves who comes from afar; here the folder admits its user alone.

- The socket is a Unix socket on Windows too, in a folder of the program's own state. Unix makes the folder `0700` and the socket `0600`; Windows gives the folder a protected ACL naming the user alone, which the socket inherits and which stops what a grant over an ancestor gives. A folder that others may enter, or that another user made, is refused.
- On Windows a window reaches that computer's own exarchates alone: places are not there yet.
- An agent's command is the same user, so the folder is denied like the keys, wherever a grant confines files ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]). Without such a grant nothing tells the agent's shell from the user: [[design/sandbox-limits|sandbox-limits]].
- No act of a window changes a grant.
- **The accounts are read by each process from the stores of its machine, and no key is sent.** A window that changes them, or that opens one of `/model`, `/login`, `/providers` and `/limits`, tells the exarchate to read them anew, naming an account that is to be used no more; the exarchate drops that account's saved key before it obeys the window's next word, and reads the stores on a thread of its own, since a keychain may hang. The declarations come first, so an endpoint that was removed is withdrawn though the sign-ins or the keychain cannot be read; and they are read again after the keychain, so that no key goes to an address that its service had before. The environment's keys, read once at the launch, outlive a change of a declaration. A reading overtaken by a later asking is thrown away, and one during which the process itself changed a key, an endpoint or a sign-in is made again, so a late one revives and undoes nothing. An exarchate that another window's change does not reach learns of it at the next of the four commands used on it.
- A window on another machine has no accounts to show: keys are typed where they are kept.

## Rejected

- **A secret beside the socket.** What may read it is what may connect.
- **Asking the kernel who connects.** That names a process, which may have passed the socket on.
- **Drawing on the server and sending the screen.** Each key would wait for the network, and the draft would die with the link.
