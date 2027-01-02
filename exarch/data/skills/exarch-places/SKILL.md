---
name: exarch-places
description: Running your shell in a container, on another machine by ssh, or in a virtual machine, and opening a window on an exarchate elsewhere. Use for `--at`, `--vm`, `--folder`, `places` or a link that fails.
---

# Shells and windows elsewhere

The person types the `exarch` commands; you say which.

## A container

In a `config.ral` (`skill exarch-settings` says which file):

```ral
return [
  places: [
    jail: [run: [podman, exec, '-i', jail, exarch], cwd: '/work'],
  ],
]
```

`run` starts exarch there; `cwd` is where the agent begins. The image needs
`exarch` and `bwrap`, and the container no added capability:

    podman run -d --name jail --user 1000 --security-opt=unmask=ALL -v "$PWD:/work" IMAGE sleep infinity
    exarch --at jail

The record of the exarchate (this process, its agents and their log) and the
model keys stay on this computer, which must stay on. No files are copied: the
project must be there already, or be mounted as above. A conversation begun on this computer cannot be
taken up at a place, nor the other way: begin a new one.

## Another machine

```ral
return [
  places: [
    box: [run: [ssh, box, exarch], cwd: '/home/me/work'],
  ],
]
```

Then `exarch --at box`. ssh should connect without asking for a password. If your
ssh shares connections (`ControlMaster`), set `ServerAliveInterval` and
`ControlPersist` too.

## A virtual machine

    exarch --vm
    exarch --vm --folder ~/code/app --folder ~/data:ro

It runs on a Mac with Apple silicon, or on Windows with the Windows Hypervisor
Platform turned on; not on Linux or an Intel Mac.

- Shared under `/work`: each `--folder`, or else the launch folder. At most eight,
  none inside another, none a whole disk or holding exarch's settings or logs.
- What survives is what is in the shared folders. `--resume --vm` starts a new
  machine.
- Network: HTTPS alone, to a list of allowed hosts; none under `confined` or a
  `deny` of `net`. On Unix `/etc/exarch/net-policy.ral` replaces the list.
- `apt install NAME` works from `ral` (not from `sh` or Python) under a grant
  that runs `apt`, `apt-get` and `dpkg`, online; `apt search WORD` finds names.

## A window on an exarchate elsewhere

On the other machine, `exarch --detach --model NAME` (or a plain `exarch`)
begins one. From here, with that machine declared under `places`:

    exarch list --at box
    exarch attach --at box NAME

With `replica: true` in the entry, a copy of the log is kept here, so later
windows fetch only what is new. It holds everything the agents read, goes into
backups, and stays at least 30 days after its last write. A cut window link is
dialled again while the window is open.

## What both ends need

- The same version of exarch.
- `--at` and `--vm` exclude each other, `--extend`, `--restrict` and `--chat`.
- A place is a Linux machine or container. Its user needs a writable `HOME` or
  `XDG_CACHE_HOME`, and `bwrap` unless the base is `dangerous`.
- Windows cannot yet use `--at`.

## Permissions there

`skill exarch-sandbox` says which rules hold at a place and in a virtual machine. At a
place, paths are the other machine's.

## A link that is cut

A place has 40 seconds to answer. A working link may be silent for 15 minutes,
as in a short sleep: the command goes on and its result arrives afterwards.
When the link ends, or stays silent longer, the shell there ends and every
process below it is killed; exarch gives the agent a fresh one when it next works, and says so. Until then the status line says `shell silent`. ssh's `ServerAliveInterval` and `ClientAliveInterval` may
cut it sooner.

Where no fresh shell can be had, the agent ends. `exarch --at box --resume` then
takes it up; it is refused while the place cannot be reached, or says that the
old shell still lives.

## A ceiling set by the other machine

The other machine can bound what any engine there may do. In its
`~/.ssh/authorized_keys`:

    restrict,command="exarch place --restrict /home/me/laptop.ral" ssh-ed25519 AAAA...

```ral
return [
  deny: [read: [`home .ssh], net: [`any]],
]
```

The key then starts engines beneath that file and gives no shell. `cwd` in the
file means the folder the command starts in, not the entry's `cwd`. Such a key
cannot serve `list --at` or `attach --at`; use a second key for windows, which
this file does not bound.
