# Install

## ral

On Linux, or a Mac with Apple silicon:

```text
curl -fsSL https://lambdabetaeta.github.io/ral/scripts/install.sh | sh
```

[The script](scripts/install.sh) installs the latest release; for another, replace the final `sh` with `sh -s ral v0.10.0`. Homebrew installs ral and exarch together:

```text
brew tap lambdabetaeta/ral https://github.com/lambdabetaeta/ral
brew install ral exarch
```

On Windows, run your processor's installer from the table below.

To make ral your login shell, give `chsh` the name `ral-sh`. An interactive session then gets ral, and a program that hands the login shell a command, such as `scp`, still gets `/bin/sh`.

<!-- ral -->

The `allutils` archives, and the Windows installers, also have coreutils, diffutils and ripgrep built in, so `ls`, `diff` and `rg` work with nothing else installed.

## exarch

On Linux, or a Mac with Apple silicon:

```text
curl -fsSL https://lambdabetaeta.github.io/ral/scripts/install.sh | sh -s exarch
```

On Windows, in PowerShell ([the script](scripts/exarch-install.ps1)):

```text
irm https://lambdabetaeta.github.io/ral/scripts/exarch-install.ps1 | iex
```

exarch reads a provider's key from its usual environment variable, such as `ANTHROPIC_API_KEY`. Without one, start it anyway, and type `/providers` to save a key or `/login` to sign in.

<!-- exarch -->

## synod

synod needs a Mac with Apple silicon, or Windows on x86-64 with the Windows Hypervisor Platform turned on.

<!-- synod -->

## From source

You need Rust and [just](https://just.systems). `just install` builds ral and exarch, installs them in cargo's `bin` directory, and links `ral-sh` to `ral` there. `just install-system` then copies `ral` and its link `ral-sh` to `/usr/local/bin` and lists `ral-sh` in `/etc/shells`, so that any user may choose it with `chsh`.

```text
git clone https://github.com/lambdabetaeta/ral
cd ral
just install
```
