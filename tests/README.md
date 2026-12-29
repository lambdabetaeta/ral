# Tests

`core` and `ral` each have one integration binary,
`<crate>/tests/integration/main.rs`, whose top-level modules are kinds below
(`common` apart): `just test <kind>::` selects one. The modules of `exarch`'s
binary are named by subject, and `netgate`, `synod` and `exarch-gui` each have
a test file of their own.

| Kind | Question | Home |
|---|---|---|
| corpus | What does this program do, or what does `--check` say of it? | `tests/` |
| api | What does the engine hand a host: values, IR, schemes, observations, sessions? | `core`, `exarch` |
| cli | What does the `ral` process do: argv, env, rc, tty, signals, exit codes? | `ral` |
| assurance | Does the OS enforce the grant? Skips without confinement; fails under `RAL_REQUIRE_SANDBOX`. On Windows confinement needs Windows 11. | `core`, `ral` |
| arch | Does the source text obey a structural law? | `lint/tests/arch` |
| ui | Do the renderer and the editor grammars behave? | `desktop/ui/tests`, `editors/` |

A test belongs to the first kind that can say it. A `.ral` program with stdin,
stdout, status and stderr fragments is corpus; a value, a sink, a span or two
runs of one session is api; argv, env, rc or a tty is cli; kernel enforcement
is assurance; source text is arch.

## Corpus
- `reject/`: `ral --check` refuses. `accept/`, `../examples/`, `../bench/`,
  `../scripts/`: it accepts.
- `run/{lang,builtins,unix}/`: `ral <name>.ral`, run from an empty directory
  with stdin `<name>.in` or null, prints `<name>.out`. `unix/` is Unix-only.

The ral blocks of `README.md`, `docs/{TUTORIAL,SPEC,PLUGINS}.md` and
`exarch/data/ral.md` are checked too: each indented block, and each fence
marked `ral` or not at all. A line with `# refused` or `# error` must be
refused, and the block accepted without it. A block may read names and `use`
modules it does not show.

Directives are leading `# key:` lines; an unknown one-word key is an error.

    # status: N          run only: exit status, default 0
    # contains: TEXT     on stderr, minus the program's own path (repeatable)
    # absent: TEXT       not on stderr (repeatable)
    # codes: T0011 ...   reject only: the diagnostic codes, in order
    # at: LINE:COL       reject only: where the first diagnostic points

## Commands

    just test [filter]   all runtime tests, e.g. `just test corpus::`
    just test-unit       unit tests alone
    just bless           rewrite run/**/*.out from current output
    just lint            formatting, clippy and the arch rules
    just ui              the renderer's type check and tests
    just editors         the editor grammars against their fixtures
