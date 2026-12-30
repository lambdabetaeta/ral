# What does not fit says so

**On the terminal screen nothing is cut without a sign: a text wraps, shows an `…`, scrolls, or is left out whole.**

## Why

A row whose end is gone reads as a whole one. The end that is cut is often what matters: the reason why an account lists no models, the key that leaves a dialog, the last words of a config change that waits for a yes.

## Where

- **One ruler.** `text::cells` (`exarch/src/tui/text.rs`) adds up the graphemes as ratatui paints them. A string's own width is less where letters join, as in Arabic, so `Line::width` and `Span::width` are banned (`clippy.toml`), and exarch does not have the crate `unicode-width`. The yes to a proposed config change rests on it: `y` counts only once each row was shown whole (`tui/proposal.rs`).
- `Row::rail` wraps what goes into the transcript.
- A diff row loses no blank where it wraps (`text::wrap`): those before a word go on with it, so that two lines which differ by one space there are drawn differently.
- `text::whole` lays the hints under the prompt and on a dialog's frame: as many as stand whole, how to leave first.
- `overlay::scrolling` gives a dialog's list what is left beside the lines that must stand, one row at the least.
- `text::cut_rows` ends what has too few rows with `… n more`: the notes of `/model`, a long sign-in address, the register.
- `status::rule_line` tries its layouts, the fullest first; state, context and price stay.
- In a formula `MathBox::blit`, in our fork of `tui-math`, asserts that a part fits. `md::typeset` runs it on a thread of its own, and shows the source of what cannot be set, a binomial among them.
- Tests: `a_text_measures_what_is_painted` (`tui/text/tests.rs`), `a_narrow_line_gives_up_what_is_worth_least` (`tui/status.rs`), and one over every dialog at 80×24 (`tui/overlay/tests.rs`).

## See also

[[design/transcript-graphic|transcript-graphic]], [[map/exarch/tui|tui]]
