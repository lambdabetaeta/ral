# synod

A desktop app that does office work in the folders that you share with it.

## What it is

synod is meant for people who do not program. You share a folder and say what you need in plain words, such as a spreadsheet made from forty invoices, a letter to each person on a list, or the text of a scanned form. It writes the documents, and tells you which files it wrote and where.

synod is built on [exarch](../exarch/index.html), whose shell is [ral](../index.html). You need not know either.

## Where things are

| On your computer | In a virtual machine on it |
| --- | --- |
| the conversation and its record | the shell, and every program that it runs |
| your sign-in | a disk of its own, discarded when the machine stops |
| your folders | the folders that you share, at most eight at once, each read-only if you choose |

The machine has its own Linux kernel and no network adapter. Its only way out is a proxy in synod, which connects only to port 443 at the public addresses of hosts named exactly on a list, and records each connection.

Where the computer cannot run the machine, as on Windows without the Windows Hypervisor Platform, synod works on the computer itself, and its window says so and why. Its programs then run under a grant: they may read and write only the shared folders and a scratch folder, may run only a fixed set of programs, and have no network.

## A program that it writes

Asked for a letter to each member on a list, the agent writes a ral program such as this one, which ral type-checks before it touches a file. You need never read it.

```ral letters.ral
let table = from-csv < members.csv
mkdir -p letters
for $table[rows] { |member|
    to-string "Dear $member[name],

Your subscription of £$member[owed] is due on 1 March.
" > "letters/$member[name].txt"
}
```

```console
$ cat members.csv
name,owed
"Ada Price, OBE",40
Tom O'Hara,25
$ ral letters.ral
$ ls letters
Ada Price, OBE.txt
Tom O'Hara.txt
$ cat 'letters/Ada Price, OBE.txt'
Dear Ada Price, OBE,

Your subscription of £40 is due on 1 March.
```

## What you should know first

A shared folder is mounted as it is, so what synod writes there is on your disk at once, and synod cannot undo it. Its instructions tell it never to overwrite or delete an original and to write new files beside it, but nothing enforces them. To be sure that a folder is not changed, share it read-only.

What the agent reads of your documents is sent to the company that runs the model. The machine keeps programs away from your other files; it does not keep the shared documents from the model.

A host on the list receives whatever is sent to it: synod checks where a connection goes, and does not inspect what it carries.

Without the machine, the grant is enforced as [ral's page](../index.html#restricting-a-command) describes, with the same limits; on Windows nothing restricts which programs a permitted program starts in turn.

## What it needs

A Mac with Apple silicon, or Windows on x86-64, and a ChatGPT account to sign in with. On Windows the machine needs the Windows Hypervisor Platform, an optional feature of Windows.

[Install synod](../install.html#synod)
