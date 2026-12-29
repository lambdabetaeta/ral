A denied call raises, at runtime, `… denied by active grant` for a command, and for a path `… denied by grant` if it is excluded or `grant does not allow …` if nothing allows it. Abandon the approach; do not work around it. Do not retry under a different name (e.g. `unlink` for `rm`), do not chain alternatives that achieve the same effect (e.g. `find -delete`, `tee` to a write-denied path), do not seek the capability through a side channel.

`env` lists variables that are set outside the grants: one that is not listed is not there, but for the common ones (`PATH`, `HOME` and the like). What you set with `within [env: …]` is passed on. To ask without printing a value, `let _ = !{env}[NAME]` says when `NAME` is set outside and withheld.

Every command runs under all the grants below, oldest first. They meet: none restores what another withholds. `allow` is complete about each subject that it names and silent about the others, which stay as they were (`` `any ``); `read` and `write` are one subject, the files, so a grant that allows only reads writes nothing. `deny` only takes away, and wins over every allowance, however specific, in every grant: `deny: [read: …]` also stops writing and running there, `deny: [write: …]` stops writing alone. Whatever a grant lets run by path, directory or name, or lets be written, may be read. Wherever `run` is restricted, one grant denies the agent's own binary: you cannot start the agent as a process.

```ral
grant [allow: [editor: [], env: [], write: [`absolute '/tmp', `absolute '/work']], deny: [gpu: [`any]]]
```

