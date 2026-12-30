<p align="center"><img src="website/logo.svg" alt="ral" width="200"></p>

# ral

A shell grounded on algebraic effects.

Running an external command is performing an effect: `git` is an *operation*,
and the OS is merely its default *interpretation*. Separate the two and you get
typed commands, scoped authority, auditing, and a sandbox from one principle.

And data stays data. Captured output is never re-lexed, word-split, or
glob-expanded, so the whole class of quoting bugs is simply gone.

A bare word is text, digits included, and a number is written in `$[…]`:
`take $[5] $lines`. A program takes words, so `head -n 5` stays as it is.

## A taste

```ral
let file = 'my report.txt'
let nlines = wc -l < $file       # capture stdout, newline stripped
rm $file                         # exactly one argument, always

curl $primary ? curl $fallback   # ? reacts to failure; | moves data

each { |f| wc -l $f } !{glob '*.rs'}       # run a command for each file
let cfg = curl -s $url | from-json         # typed pipeline, checked before it runs

with-temp-dir { |dir|                     # removed when the body ends
    curl -fsS -o "$dir/archive" $url
    tar -xf "$dir/archive" -C $dir
}

grant [allow: [run: [`name git], read: [`absolute /src]], deny: [net: [`any]]] {
    git log              # permitted
    curl $url            # denied
}
```

Start with the [tutorial](docs/TUTORIAL.md); [examples/](examples) sets
complete scripts against the bash they replace.

## Design

- **Syscalls are effects.** Authority, audit, and failure all fall out of that.
- **Values are not commands.** Call-by-push-value: `{M}` thunks, `!` forces,
  `$` reads.
- **Handlers reinterpret commands** — `within [handlers: …]` for mocks,
  redirection, instrumentation.
- **Capabilities only shrink.** `grant` allows and denies; nested, it never amplifies.
- **Authority is dynamic, data is lexical.** No mutation, only shadowing.
- **Most control flow is a library.** `for`, `retry`, and `with-temp-dir` are
  functions over blocks; named dynamic scopes such as `try` and `guard` need
  machine frames.
- **`if` takes a `Bool`**, never an exit status. `||` and `&&` join `Bool`s
  inside `$[…]`, never commands.
- **Inferred types**, row-typed records, type errors before any process starts;
  decoded data is checked when it arrives.
- **Not POSIX**, on purpose: no word splitting, no `$IFS`, no unquoted globs.

The [rationale](docs/RATIONALE.md) and [spec](docs/SPEC.md) say it at length;
both live at <https://lambdabetaeta.github.io/ral/>.

## Install

```sh
curl -fsSL https://lambdabetaeta.github.io/ral/scripts/install.sh | sh
```

This installs the latest release. To select a tag, replace `sh` with
`sh -s ral v0.10.0`.

```sh
brew tap lambdabetaeta/ral https://github.com/lambdabetaeta/ral
brew install ral exarch
```

For a manual macOS/Linux install, download the matching `.tar.gz` from the
[latest release](https://github.com/lambdabetaeta/ral/releases/latest) and extract
it into a dedicated directory, for example:

```sh
tar -xzf ral-linux-x86_64.tar.gz
./ral-linux-x86_64
```

The executable keeps the archive's platform name (including `-allutils` for
with-utils builds). Keep `NOTICE`, `LICENSE-APACHE`, `LICENSE-MIT`, and
`THIRDPARTY-RAL` with it; if installing the executable elsewhere as `ral`,
retain those files too.

On Windows, run `ral-windows.msi` (on ARM64, `ral-windows-arm64.msi`) from the
same release; the installer retains these legal files. From source:
`cargo install --path ral`.

## Usage

```sh
ral                       # interactive
ral script.ral a b        # args is [a, b]
ral -c 'echo hello'
ral --check script.ral    # type-check only
ral --audit script.ral    # audit report as JSON on stderr
```

`ral-sh` is ral by another name, for `chsh`: interactive sessions get ral,
POSIX command strings and scripts go to `/bin/sh`, so scp and rsync never notice.

For interactive configuration, copy [docs/rc.example](docs/rc.example) to
`~/.config/ral/rc`. The rc ends in a record of all eleven top-level keys,
`limits` and `theme` with every key of theirs; `` `inherit `` keeps ral's or the
system's existing setting, and `` `set v `` overrides it. See
[SPEC §24](docs/SPEC.md#24-the-rc). For plugins,
copy [docs/plugins.example.ral](docs/plugins.example.ral) to
`~/.config/ral/plugins.ral`, and the folder [plugins/](plugins) to
`~/.config/ral/plugins/`.

## Around the shell

- **[exarch](exarch/README.md)** — a coding agent whose only tool is ral; its
  sandbox is `grant`. It calls the tools of MCP servers from that
  shell ([how](exarch/README.md#mcp-servers)).
- **[synod](https://lambdabetaeta.github.io/ral/synod/)** — exarch for office work: grant it a folder and it does the job
  there, inside a real VM.
- **[chat-servers/](chat-servers/README.md)** — MCP servers that put exarch
  agents in Zulip and Discord.
- **[plugins/](plugins)** — autosuggestions, fzf pickers, zoxide, written in ral;
  [docs/PLUGINS.md](docs/PLUGINS.md) says how to write one.
- **[editors/](editors)** — tree-sitter grammar and syntax files for most
  editors.
- **[docs/ral-wiki](docs/ral-wiki)** — design chapters and the decision log.

## License

Original workspace code is MIT OR Apache-2.0. Codex-derived portions are
Apache-2.0-only; see [NOTICE](NOTICE). Third-party dependencies retain their
own terms, reproduced in the `THIRDPARTY-*` file shipped beside each binary.
Funded by the Advanced Research + Invention Agency (ARIA).
