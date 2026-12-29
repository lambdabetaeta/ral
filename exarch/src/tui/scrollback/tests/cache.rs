//! The rows kept against laying out the whole transcript.

use super::*;
use crate::tui::scrollback::{BlockRows, RowPos};

/// Every row of the transcript, laid from the first block on.
fn whole(sb: &Scrollback) -> Vec<(RowPos, Row)> {
    let mut above = RowAbove::Other;
    let mut out = Vec::new();
    for block in 0..sb.total() {
        let laid = block.checked_sub(sb.tail.from).map_or_else(
            || BlockRows::under(above, sb.draw(block)),
            |i| sb.tail.blocks[i].clone(),
        );
        above = laid.foot.unwrap_or(above);
        let rows = laid.rows.into_iter().enumerate();
        out.extend(rows.map(|(row, line)| (RowPos { block, row }, line)));
    }
    out
}

fn plain<'a>(rows: impl IntoIterator<Item = &'a Row>) -> Vec<String> {
    rows.into_iter().map(Row::plain).collect()
}

/// Draw a frame and hold it, and the rows kept, to the whole layout.
fn frame(sb: &mut Scrollback, width: u16, height: usize, open: (&str, &str)) -> RenderWindow {
    sb.set_width(width);
    let held = (!sb.sticky).then_some(sb.top);
    let reached = sb.reached;
    let window = sb.render_window(width, height, open);
    let all = whole(sb);
    let end = all.len().saturating_sub(height);
    // The end, or as far as the text had moved up; within a run, its head.
    let laid = sb.laid(reached.block);
    let run = sb.mirror.fold.blocks().get(reached.block);
    let run = run.is_some_and(|b| matches!(b.kind(), BlockKind::Burst(_)));
    let head = (laid.filter(|_| run))
        .and_then(|laid| (laid.thinking..laid.rows.len()).find(|&row| !laid.rows[row].is_blank()));
    let row = reached.row.min(head.unwrap_or(usize::MAX));
    let block = reached.block;
    let reached = all.iter().position(|(at, _)| *at == RowPos { block, row });
    let text = |&i: &usize| all[i..].iter().any(|(_, row)| !row.is_blank());
    let bottom = reached.filter(text).map_or(end, |i| i.max(end));
    // The reader keeps his block, and his row as far as the block still has it.
    let start = held.map_or(bottom, |top| {
        let row = |(at, _): &(RowPos, Row)| {
            at.block > top.block || at.block == top.block && at.row >= top.row
        };
        let inside = all.iter().rposition(|(at, _)| at.block == top.block);
        let found = all.iter().position(row).unwrap_or(all.len());
        match inside {
            Some(last) if found > last => last,
            _ => found,
        }
        .min(bottom)
    });
    let shown = &all[start..all.len().min(start + height)];
    assert_eq!(plain(&window.lines), plain(shown.iter().map(|(_, r)| r)));
    let places: Vec<_> = shown.iter().map(|&(at, _)| at).collect();
    assert_eq!(window.places, places);
    assert_eq!(sb.sticky, start == bottom);
    for (&block, laid) in sb.kept.range(..sb.tail.from) {
        let rows = all.iter().filter(|(at, _)| at.block == block);
        assert_eq!(
            plain(&laid.rows),
            plain(rows.map(|(_, r)| r)),
            "block {block}"
        );
    }
    assert!(sb.kept.len() <= sb.cap);
    window
}

fn small(cap: usize) -> Scrollback {
    Scrollback {
        cap,
        ..scrollback()
    }
}

fn random(seed: &mut u64, below: usize) -> usize {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    usize::try_from(*seed % below as u64).unwrap()
}

/// A request's breadcrumb: outside a burst, a block with no rows.
fn turn(sb: &mut Scrollback, log: &mut Stream) {
    let turn = Forensic::TurnStarted {
        turn: 1,
        tuning: crate::provider::Tuning::initial(),
        via: None,
    };
    let _ = log.land(sb, Record::Forensic(turn));
}

/// One of each kind of block the collapse rule tells apart, and changes behind the
/// tail.
fn append(sb: &mut Scrollback, log: &mut Stream, seed: &mut u64, calls: &mut Vec<Seq>) {
    let i = random(seed, 100);
    match random(seed, 10) {
        0 => log.say(sb, &format!("answer {i}\n\nwith a second paragraph of some length, long enough to wrap when the window is narrow\n")),
        1 => fill(sb, log, 1),
        2 => calls.push(log.call(sb, "look", &format!("read 'f{i}'"))),
        3 => {
            let _ = log.land(
                sb,
                Record::Display(ViewEvent::Thinking {
                    text: format!("thought {i}\n"),
                }),
            );
        }
        4 => sb.push_chrome(Chrome::Prompt(format!("prompt {i}"))),
        5 => {
            let _ = log.land(sb, prompt(&format!("ask {i}")).into());
        }
        6 => {
            let at = random(seed, calls.len().max(1));
            if let Some(&call) = calls.get(at) {
                let _ = log.land(
                    sb,
                    Record::Display(ViewEvent::Verdict {
                        call: BlockId::new(call),
                        verdict: Verdict::of("a\nb\n", false),
                    }),
                );
            }
        }
        7 => {
            let _ = log.land(sb, Record::Transcript(Transcript::Rewound { anchor: 99 }));
        }
        8 => turn(sb, log),
        _ => {
            let _ = log.call(sb, "run", "ls");
        }
    }
}

#[test]
fn what_is_kept_reads_as_the_whole_layout() {
    for case in 1..=60_u64 {
        let mut seed = case * 0x9e37_79b9;
        let mut sb = small(1 + random(&mut seed, 6));
        let mut log = Stream::new();
        let mut calls = Vec::new();
        let (mut width, mut height) = (READ_W, 7);
        let mut open = ("", "");
        for _ in 0..150 {
            match random(&mut seed, 12) {
                0..4 => append(&mut sb, &mut log, &mut seed, &mut calls),
                4 => scroll(&mut sb, &mut seed, true),
                5 => scroll(&mut sb, &mut seed, false),
                6 => width = [30, 60, READ_W][random(&mut seed, 3)],
                7 => height = 1 + random(&mut seed, 20),
                8 => sb.set_thinking_level([Detail::Summary, Detail::Full][random(&mut seed, 2)]),
                9 => {
                    open = [("", ""), ("saying so", ""), ("", "musing"), ("so", "hm")]
                        [random(&mut seed, 4)];
                }
                10 => {
                    let window = frame(&mut sb, width, height, open);
                    if let Some(&at) = window.places.first()
                        && let Some(hit) = sb.block_at(at)
                    {
                        let _ = sb.cycle_block(hit);
                    }
                }
                _ => {
                    let all = whole(&sb);
                    if all.is_empty() {
                        continue;
                    }
                    let (a, b) = (random(&mut seed, all.len()), random(&mut seed, all.len()));
                    let (a, b) = (a.min(b), a.max(b));
                    let lo = Cell {
                        at: all[a].0,
                        col: 0,
                    };
                    let hi = Cell {
                        at: all[b].0,
                        col: u16::MAX,
                    };
                    let text = plain(all[a..=b].iter().map(|(_, r)| r)).join("\n");
                    assert_eq!(sb.selection_text(lo, hi), text);
                }
            }
            let _ = frame(&mut sb, width, height, open);
        }
    }
}

/// Scroll a random way and hold the top to the row so many along the whole
/// layout.  A top that no longer names a row is left to the next frame.
fn scroll(sb: &mut Scrollback, seed: &mut u64, up: bool) {
    let all = whole(sb);
    let found = all.iter().position(|&(at, _)| at == sb.top);
    let n = random(seed, 30);
    if up {
        sb.scroll_up(n);
    } else {
        sb.scroll_down(n);
    }
    if let Some(i) = found {
        let to = if up {
            Some(i.saturating_sub(n))
        } else {
            Some(i + n).filter(|&to| to < all.len())
        };
        // The top may name a block without rows: what counts is the row after it.
        let shown = all.iter().find(|&&(at, _)| at >= sb.top).map(|&(at, _)| at);
        assert_eq!(shown, to.map(|to| all[to].0));
    }
}

/// A record may land, and a gesture be read, before the next frame.
#[test]
fn what_is_read_between_a_record_and_its_frame_is_the_record() {
    let mut sb = scrollback();
    let mut log = Stream::new();
    fill(&mut sb, &mut log, 30);
    let live = sb.render_window(READ_W, 8, ("an answer in hand", ""));
    let hi = Cell {
        at: *live.places.last().unwrap(),
        col: u16::MAX,
    };
    let lo = Cell {
        at: live.places[0],
        col: 0,
    };
    assert!(sb.finished(lo.at) && !sb.finished(hi.at));
    fill(&mut sb, &mut log, 30);
    assert!(!sb.selection_text(lo, hi).contains("in hand"));
    let (_, cut) = sb.render_cut_window(READ_W, 9, 99, ("", ""));
    assert_eq!(cut, None);
    // Scrolled past the bottom and back before a frame, it still follows.
    let _ = sb.render_window(READ_W, 8, ("", ""));
    sb.scroll_down(20);
    sb.scroll_down(20);
    sb.scroll_up(5);
    assert_eq!(sb.render_window(READ_W, 8, ("", "")).scroll_pct, Some(100));
}

/// `n` prompts, numbered from 1, each a block.
fn prompts(sb: &mut Scrollback, log: &mut Stream, n: u64) {
    for turn in 1..=n {
        let _ = log.land(
            sb,
            Record::Transcript(Transcript::UserPrompt {
                turn,
                text: format!("prompt {turn}"),
                voice: Voice::Human,
            }),
        );
    }
}

#[test]
fn the_first_block_is_reached_and_offered_however_many_follow() {
    let mut sb = scrollback();
    prompts(&mut sb, &mut Stream::new(), 10_100);
    let _ = sb.render_window(READ_W, 10, ("", ""));
    assert_eq!(sb.prompts()[0].0, 1);
    sb.scroll_up(usize::MAX);
    let window = sb.render_window(READ_W, 10, ("", ""));
    assert_eq!(window.places[0], RowPos::default());
    assert!(window.lines.iter().any(|r| r.plain().contains("prompt 1")));
    assert_eq!(window.scroll_pct, Some(0));
}

#[test]
fn a_first_frame_lays_one_screen() {
    let mut sb = scrollback();
    fill(&mut sb, &mut Stream::new(), 5_000);
    let window = sb.render_window(READ_W, 10, ("", ""));
    assert!(sb.kept.len() <= 10, "{}", sb.kept.len());
    assert_eq!(window.scroll_pct, Some(100));
    sb.scroll_up(2_000);
    let pct = sb.render_window(READ_W, 10, ("", "")).scroll_pct.unwrap();
    assert!((1..100).contains(&pct), "{pct}");
}

#[test]
fn a_selection_longer_than_what_is_kept_copies_all_of_it() {
    let mut sb = small(4);
    fill(&mut sb, &mut Stream::new(), 50);
    let low = frame(&mut sb, READ_W, 5, ("", ""));
    let hi = Cell {
        at: low.places[4],
        col: u16::MAX,
    };
    sb.scroll_up(usize::MAX);
    let high = frame(&mut sb, READ_W, 5, ("", ""));
    let lo = Cell {
        at: high.places[0],
        col: 0,
    };
    let copied = sb.selection_text(lo, hi);
    for i in 0..50 {
        assert!(copied.contains(&format!("marker {i}")), "marker {i}");
    }
    assert_eq!(copied, plain(whole(&sb).iter().map(|(_, r)| r)).join("\n"));
}

/// Were each looked at once for every other, this would not end.
#[test]
fn a_long_stretch_of_blocks_without_rows_is_crossed() {
    let mut sb = scrollback();
    let mut log = Stream::new();
    fill(&mut sb, &mut log, 20);
    for _ in 0..50_000 {
        turn(&mut sb, &mut log);
    }
    fill(&mut sb, &mut log, 20);
    let window = sb.render_window(READ_W, 9, ("", ""));
    let hi = Cell {
        at: window.places[8],
        col: u16::MAX,
    };
    sb.scroll_up(usize::MAX);
    let lo = Cell {
        at: sb.render_window(READ_W, 9, ("", "")).places[0],
        col: 0,
    };
    assert_eq!(sb.selection_text(lo, hi).matches("marker").count(), 40);
}

/// A tall block does not hold the figure still while it is read.
#[test]
fn the_percentage_moves_within_a_block() {
    let mut sb = scrollback();
    Stream::new().say(&mut sb, &"a line\n\n".repeat(400));
    let _ = sb.render_window(READ_W, 9, ("", ""));
    sb.scroll_up(400);
    let pct = sb.render_window(READ_W, 9, ("", "")).scroll_pct.unwrap();
    assert!((45..55).contains(&pct), "{pct}");
}

#[test]
fn a_resize_and_thinking_keep_the_reader_at_his_block_and_row() {
    let mut sb = scrollback();
    let mut log = Stream::new();
    for i in 0..30 {
        let _ = log.land(
            &mut sb,
            Record::Display(ViewEvent::Thinking {
                text: format!("thought {i}\n\nand more of it\n"),
            }),
        );
        log.say(
            &mut sb,
            "one line of an answer that wraps once the window is made narrow enough to do it\n",
        );
    }
    let _ = sb.render_window(READ_W, 8, ("", ""));
    sb.scroll_up(61);
    let top = sb.render_window(READ_W, 8, ("", "")).places[0];
    for window in [
        frame(&mut sb, 40, 8, ("", "")),
        frame(&mut sb, READ_W, 8, ("", "")),
    ] {
        assert_eq!(window.places[0].block, top.block);
    }
    sb.set_thinking_level(Detail::Summary);
    assert_eq!(
        frame(&mut sb, READ_W, 8, ("", "")).places[0].block,
        top.block
    );
}

#[test]
fn a_resize_keeps_the_reader_near_his_line_of_a_tall_block() {
    let mut sb = scrollback();
    let words: Vec<_> = (0..2_000).map(|i| format!("w{i}")).collect();
    Stream::new().say(&mut sb, &words.join(" "));
    let _ = sb.render_window(READ_W, 9, ("", ""));
    sb.scroll_up(60);
    let mut first = |width| {
        let line = sb.render_window(width, 9, ("", "")).lines[0].plain();
        line.trim_start()[1..]
            .split(' ')
            .next()
            .unwrap()
            .parse::<u32>()
            .unwrap()
    };
    let wide = first(READ_W);
    for width in [40, 90, READ_W] {
        assert!(wide.abs_diff(first(width)) < 60, "{wide} {}", first(width));
    }
}

/// A cut far back is jumped to, not walked to, and leaves no trace on the
/// reader's own place.
#[test]
fn a_preview_far_back_jumps_and_keeps_the_readers_place() {
    let mut sb = scrollback();
    prompts(&mut sb, &mut Stream::new(), 3_000);
    let before = sb.render_window(READ_W, 9, ("", ""));
    let (window, cut) = sb.render_cut_window(READ_W, 9, 5, ("", ""));
    let cut = cut.expect("turn 5 is resident");
    assert!(window.places.iter().any(|at| at.block == cut));
    assert!(sb.kept.len() < 20, "{}", sb.kept.len());
    let after = sb.render_window(READ_W, 9, ("", ""));
    assert_eq!(after.places, before.places);
}
