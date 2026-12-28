# synod

Office work, done in the folders that you share with it.

## What it is

It is a desktop app for people who do not program. You share a folder, and say in plain words what you need: a spreadsheet from forty invoices, a letter to each name in a list, the text of a scanned form. It writes the documents, and tells you what it wrote and where.

Beneath it is [exarch](../exarch/index.html), and beneath that [ral](../index.html). You need to know neither.

## Where things are

| On your computer | In a virtual machine on it |
| --- | --- |
| the conversation, and its record | the shell, and every program that it runs |
| your sign-in | a disk of its own, thrown away when the machine stops |
| your folders, where they always were | the folders that you share, at most eight at once, each for reading alone if you wish |

The machine has a kernel of its own and no network card. Its one way out is a gate in the app, which opens a connection only to the public addresses of hosts on a list, by exact name, and writes each one down.

## What happens beneath

You ask for a letter to everybody on a list. What does the work is a program of this kind, which you can ignore, and which a machine has checked before it touched a file.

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

- **The folders are the real ones.** A file is saved to your disk at the moment that it is written, and there is no way to take it back. synod is told to keep your originals and write beside them, but that is an instruction and not a wall. For a wall, share the folder for reading only.
- **The model reads what it works on.** The machine keeps programs away from the rest of your files. It does not keep the documents that you share from the company that runs the model.
- **A list of hosts is not a filter.** A host that is on the list receives whatever is sent to it.

## What it needs

An Apple silicon Mac, or 64-bit Windows with the Windows Hypervisor Platform, and a ChatGPT account to sign in with. Where there is no virtual machine, synod does not start; it has no weaker mode.

[Install synod](../install.html#synod)
