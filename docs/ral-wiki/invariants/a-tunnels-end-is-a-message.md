# A tunnel's end is a message

**Between PID 1 and the gate every end of a tunnel is bytes in its stream, never a shutdown or a close, so a carrier that loses either loses no end.**

## Why

A tunnel crosses a relay inside the hypervisor. On macOS one whose source is closed lost PID 1's shutdown once a mebibyte had gone each way: the origin was never told, and the tunnel kept its place for ever. OpenVMM's relay passes a host's whole close on as an end. A carrier is now asked only to deliver, in order, the bytes it took.

## The frames

A frame is a little-endian `u16` and that many bytes. The length 0 is *End*: this direction is whole. `u16::MAX` is *Gone*: the sender's last word. Every other length is data, so none is out of bounds, and none is used to allocate.

- Only End is an end. Gone before it, or an end of the carrier itself, is a loss, and a loss resets the program's or the origin's socket.
- Each side says Gone once both directions have ended, or as soon as either is lost, or, at the gate, when it judges no further. In `carry`, and after a refusal, it then reads on until it hears Gone, for 5 s at most, and closes. A stopped gate says nothing more: its machine has ended.
- A last word that finds no room waits, since the other side's application may only have paused. So between two honest sides, over a carrier that delivers what it took, every loss is told.
- The reset at a socket is TCP's to deliver. On macOS one has been seen not to reach a reader that had stopped. The program's socket is Linux's; a Mac host resets only its socket to the origin.
- A frame that fails, perhaps half written, is the last: anything after it would be read as its bytes. The loss is then the carrier's end.
- What may stay for ever is a tunnel in which nobody has ended or left, one that waits for a program, an origin or a guest which takes nothing, and one whose program ended and then reset while the origin says nothing, since nobody watches that socket until the other direction ends.

## No thread blocks

A shutdown wakes no blocked read on Windows, can miss one on macOS, and wakes a blocked write only by sending an end. So both sockets are nonblocking, and every wait is a `poll` of at most `LOOK` (500 ms) which then asks whether the tunnel is given up or the gate stopped (`Socket::when`). No socket is shut to wake a thread. A local socket's writes are shut in one line, in `download`, once End is heard; every other way out closes it with a linger of zero, which is a reset.

## Where

- `guest-abi/src/tunnel.rs`: `split` gives the two directions; dropping `Outbound` says Gone, which covers a full gate, a refused thread and a panic; `carry` is the one function that copies, called by PID 1 and by the gate.
- Pinned over `relay::deaf_pair`, a carrier that tells of no shutdown and no close: `guest-abi/src/tunnel/tests.rs`, on every system, and on Unix `a_carrier_that_tells_of_no_end_holds_no_place`, `every_way_out_of_the_gate_is_told` and the two of a stop in `netgate/tests/loopback.rs`.

## See also

[[design/egress|egress]], [[map/vm|vm]], [[invariants/boot-media-skew-fails-packaging|boot-media-skew-fails-packaging]].
