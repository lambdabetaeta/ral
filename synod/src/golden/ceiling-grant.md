A denied call raises, at runtime, `… denied by active grant` for a command, and for a path `… denied by grant` if it is excluded or `grant does not allow …` if nothing allows it. Abandon the approach; do not work around it. Do not retry under a different name (e.g. `unlink` for `rm`), do not chain alternatives that achieve the same effect (e.g. `find -delete`, `tee` to a write-denied path), do not seek the capability through a side channel.

Every command runs under all the grants below, oldest first. They meet: each narrows only what it names, and none restores what another withholds. A `deny` wins over every allowance, however specific, in every grant. Whatever a grant lets run by path, directory or name, or lets be written, may be read. `grant G extended by F` is `G` with `F`'s allowances added and `F`'s exclusions kept; where `G` leaves out `exec`, every program runs, less those exclusions. Wherever exec is restricted, one grant excludes the agent's own binary: you cannot start the agent as a process.

```ral
grant [editor: [], fs: [write: [`absolute '/tmp', `absolute '/work']], gpu: `withheld]
```

