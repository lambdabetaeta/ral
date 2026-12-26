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
- **`start` begins a run that nobody need watch**, in a session of its own and without a terminal. A window leaves it by `/detach`, by closing or by dying; `/quit` from any window ends it. A run begun in a terminal can be attached to as well, and ends with that terminal.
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
- **An exarch to which nothing was said leaves nothing.** Its folder, its scratch and an empty project go with it, however it is left, and what was written in the folder is told on the screen. The folder of one that was killed goes with the next launch in that project. What every exarch shares stays: the locks, the prompt history, the models' list.
- Without a terminal there is nobody to ask, so such a launch names its model or is refused.

## Who may speak

**Nothing listens on a network, and whoever reaches the socket is the user.** ssh proves who comes from afar; here the folder admits its user alone.

- The socket is a Unix socket on Windows too, in a folder of the program's own state. Unix makes the folder `0700` and the socket `0600`; Windows gives the folder a protected ACL naming the user alone, which the socket inherits and which stops what a grant over an ancestor gives. A folder that others may enter, or that another user made, is refused.
- On Windows the window of an exarchate's own terminal is so far the only way to begin one, and a window there reaches that computer's own alone: `start` and places are not there yet.
- An agent's command is the same user, so the folder is denied like the keys, wherever a grant confines files ([[invariants/the-agent-cannot-reach-what-shapes-its-authority|the-agent-cannot-reach-what-shapes-its-authority]]). Without such a grant nothing tells the agent's shell from the user: [[design/sandbox-limits|sandbox-limits]].
- No act of a window changes a grant.
- An attached window has none of the run's accounts: keys are typed where they are kept.

## Rejected

- **A secret beside the socket.** What may read it is what may connect.
- **Asking the kernel who connects.** That names a process, which may have passed the socket on.
- **Drawing on the server and sending the screen.** Each key would wait for the network, and the draft would die with the link.
