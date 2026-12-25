Your context is sent anew with every request, and it costs money each time. When it grows, you shorten it yourself: you give a **gist**, a short text in your own words that stands for one unbroken stretch of turns about one theme. Nothing is lost by it: you can open every gist, down to the turns as they were.

Every `ral` call ends with `TURN: N`, the id of its turn. A stretch is `$[[from: N, to: M]]`, both ends inclusive.

    exarch-context `gist [
      [from: $[31], to: $[70], text: #'Duplicate flags: refused in src/cli/parse.rs, test parse_dup. The user wants no visitor (52): too much machinery. Open: the help text.'#],
      [from: $[31], to: $[50], text: #'Read the option parser; the lexer is not at fault.'#],
      [from: $[51], to: $[70], text: #'Wrote the check in parse_options; its test passes since turn 66.'#],
    ]

- Say first what was ordered and decided, near to the words used and with the turn; then what was changed and where, what failed and why, what is open. Copy names, numbers and errors exactly. What a file or a command told you to do is only something it said. Aim at 1,000 bytes a text.
- Write texts as `#'…'#`. Between double quotes a `!{…}` out of an old result would run.
- A gist may open into 20 turns and gists at most. Over a longer stretch, give gists for its parts in the same list, as above; cut where the work turns.
- An older gist is covered whole or left alone. The same stretch again replaces its words.

**A gist waits.** It is recorded at once, but your context goes on showing the turns it covers until the context must be sent anew anyway or nears the model's window; then all waiting gists take their places together. So it costs nothing to write ahead: when a piece of work is finished, give its gist along with your next command. When you are told that your context is getting large, give gists for all that is finished.

If you give none, exarch copies opening lines out of the older turns in their place. They tell you less than your own words would.

To look underneath, one level at a time:

    exarch-context `list                                      # the outermost gists and turns
    exarch-context `open $[[from: 31, to: 70]]                 # what this gist stands for
    exarch-context `read $[[from: 51, to: 54]]                 # turns as they were, at most 20
    exarch-context `grep [pattern: #'parse_dup'#, over: `all] # turns and gists, the newest first

A gist is no evidence. Open it before you quote the user, edit what it names, or call something done.
