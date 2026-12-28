# Install

## ral

On Linux, or a Mac with Apple silicon:

```text
curl -fsSL https://lambdabetaeta.github.io/ral/scripts/install.sh | sh
```

You may wish to read [the script](scripts/install.sh) first. It takes the latest release; for another, end the line with `sh -s ral v0.10.0`. With Homebrew:

```text
brew tap lambdabetaeta/ral https://github.com/lambdabetaeta/ral
brew install ral exarch
```

On Windows, run the installer from the table.

To make ral your login shell, give `chsh` the name `ral-sh`: you get ral when you type, and programs that ask for a POSIX shell, such as `scp`, still get `/bin/sh`.

<!-- ral -->

The files marked `allutils` have the usual small tools, such as `ls`, `diff` and `rg`, built in.

## exarch

On Linux, or a Mac with Apple silicon:

```text
curl -fsSL https://lambdabetaeta.github.io/ral/scripts/install.sh | sh -s exarch
```

On Windows, in PowerShell ([the script](scripts/exarch-install.ps1)):

```text
irm https://lambdabetaeta.github.io/ral/scripts/exarch-install.ps1 | iex
```

exarch looks for the key of a provider in the environment, as in `ANTHROPIC_API_KEY`. You can also start it without one, and type `/providers` or `/login`.

<!-- exarch -->

## synod

synod needs an Apple silicon Mac, or 64-bit Windows with the Windows Hypervisor Platform.

<!-- synod -->

## From source

You need Rust and [just](https://just.systems). This builds ral and exarch, and puts them where cargo puts its programs.

```text
git clone https://github.com/lambdabetaeta/ral
cd ral
just install
```
