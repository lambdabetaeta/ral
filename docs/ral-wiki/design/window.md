# A window on a run

**A window is a fold of the run's log and a sender of acts, and an act is a line of that log, so a window needs nothing that only the run's process has.**

- **One thing is read.** Who lives, what is queued, what is pinned, which model and what was spent are all folded from the lines. The window asks the run nothing and keeps no second copy.
- **What no line says is a state, not a history:** the unfinished line of an answer, what an agent is doing, whether it is gone. A window that fell behind is told what is, so one that does not read costs nothing that grows.
- **A repeat does nothing.** A window numbers its acts, the line an act causes bears the number, and the run drops a number that is not above the window's last. The answer to "was it done?" is in the log.
- **Words wait for certification.** A prompt that a Stop, a recall or a close took out of the queue returns to the draft only once the line that took it is durable. Else a power cut could leave it both in the draft and with the agent.
- **A Stop belongs to its moment:** it names the job, and its stream leads to one process of the run, so one that arrives late stops nothing.
- **Nothing is concluded from silence.** The run says that it is over; a stream that merely ends is a lost link.
