// SPDX-License-Identifier: Apache-2.0
// Copyright 2025 OpenAI

//! Timing-based fallback for unbracketed paste, inspired by `OpenAI` Codex's
//! `codex-rs/tui/src/bottom_pane/paste_burst.rs` (Apache-2.0).
//!
//! Timing cannot distinguish every paste from typing. This is not a security
//! boundary; bracketed paste is safest. Text normalization belongs to the owner.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

const CHAR_GAP: Duration = Duration::from_millis(8);
const SUPPRESS: Duration = Duration::from_millis(120);
#[cfg(windows)]
const IDLE: Duration = Duration::from_millis(60);
#[cfg(not(windows))]
const IDLE: Duration = CHAR_GAP;
const CHUNK_BYTES: usize = 4096;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Input {
    Key(KeyEvent),
    Paste(String),
}

#[derive(Default)]
enum Buffer {
    #[default]
    Empty,
    /// One text key, held until the gap shows whether a burst follows.
    First { key: KeyEvent, ch: char },
    /// A burst's text not yet delivered; empty once delivered mid-burst.
    Burst(String),
}

/// All time is supplied by the caller; storage is bounded to one UTF-8 chunk.
#[derive(Default)]
pub(super) struct PasteBurst {
    buffer: Buffer,
    deadline: Option<Instant>,
    suppress_until: Option<Instant>,
}

impl PasteBurst {
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn flush_due(&mut self, now: Instant) -> Vec<Input> {
        if self.suppress_until.is_some_and(|at| now >= at) {
            self.suppress_until = None;
        }
        if self.deadline.is_some_and(|at| now >= at) {
            self.drain()
        } else {
            Vec::new()
        }
    }

    /// Deliver text before a possible owner change without splitting its timing window.
    pub(super) fn flush_pending(&mut self) -> Vec<Input> {
        match &mut self.buffer {
            Buffer::First { key, .. } => {
                let key = *key;
                self.buffer = Buffer::Burst(String::new());
                vec![Input::Key(key)]
            }
            Buffer::Burst(s) if !s.is_empty() => {
                vec![Input::Paste(std::mem::take(s))]
            }
            _ => Vec::new(),
        }
    }

    /// Flush in order before a non-text event or a confirmed owner transition.
    pub(super) fn finish(&mut self) -> Vec<Input> {
        self.suppress_until = None;
        self.drain()
    }

    fn drain(&mut self) -> Vec<Input> {
        self.deadline = None;
        match std::mem::take(&mut self.buffer) {
            Buffer::Empty => Vec::new(),
            Buffer::First { key, .. } => vec![Input::Key(key)],
            Buffer::Burst(s) if s.is_empty() => Vec::new(),
            Buffer::Burst(s) => vec![Input::Paste(s)],
        }
    }

    pub(super) fn key(&mut self, key: KeyEvent, now: Instant) -> Vec<Input> {
        let mut out = self.flush_due(now);
        let text = text_char(key);
        let pending = !matches!(self.buffer, Buffer::Empty);
        let control = matches!(key.code, KeyCode::Enter | KeyCode::Tab | KeyCode::BackTab)
            && (key.modifiers - KeyModifiers::SHIFT).is_empty()
            && (pending || self.suppress_until.is_some());
        if let Some(c) = text.or_else(|| {
            control.then_some(if key.code == KeyCode::Enter {
                '\n'
            } else {
                '\t'
            })
        }) {
            let mut burst = match std::mem::take(&mut self.buffer) {
                Buffer::Empty if !control => {
                    self.buffer = Buffer::First { key, ch: c };
                    self.deadline = Some(now + CHAR_GAP);
                    return out;
                }
                Buffer::Empty => String::new(),
                Buffer::First { ch, .. } => ch.to_string(),
                Buffer::Burst(s) => s,
            };
            burst.push(c);
            if burst.len() >= CHUNK_BYTES {
                out.push(Input::Paste(std::mem::take(&mut burst)));
            }
            self.buffer = Buffer::Burst(burst);
            self.suppress_until = Some(now + SUPPRESS);
            self.deadline = Some(now + IDLE);
        } else {
            out.extend(self.finish());
            out.push(Input::Key(key));
        }
        out
    }
}

pub(super) fn text_char(key: KeyEvent) -> Option<char> {
    let KeyCode::Char(c) = key.code else {
        return None;
    };
    let plain = (key.modifiers - KeyModifiers::SHIFT).is_empty();
    // Windows reports AltGr text as Ctrl+Alt.
    let altgr = cfg!(windows)
        && key
            .modifiers
            .contains(KeyModifiers::CONTROL | KeyModifiers::ALT)
        && (key.modifiers - KeyModifiers::CONTROL - KeyModifiers::ALT - KeyModifiers::SHIFT)
            .is_empty();
    ((plain || altgr) && !c.is_control()).then_some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// Feeds each code at its offset from one start.
    fn fed(codes: &[(KeyCode, Duration)]) -> (PasteBurst, Instant, Vec<Input>) {
        let now = Instant::now();
        let mut burst = PasteBurst::default();
        let mut out = Vec::new();
        for (code, after) in codes {
            out.extend(burst.key(key(*code), now + *after));
        }
        (burst, now, out)
    }

    const AT_ONCE: Duration = Duration::ZERO;
    const A: KeyCode = KeyCode::Char('a');
    const B: KeyCode = KeyCode::Char('b');

    #[test]
    fn a_solitary_character_is_delivered_as_its_key() {
        let now = Instant::now();
        let mut burst = PasteBurst::default();
        let shifted = KeyEvent::new(KeyCode::Char('λ'), KeyModifiers::SHIFT);
        assert_eq!(burst.key(shifted, now), []);
        assert_eq!(burst.flush_due(now + CHAR_GAP), [Input::Key(shifted)]);

        // A later key sees that the gap has passed without a tick.
        let (mut burst, _, out) = fed(&[(A, AT_ONCE), (KeyCode::Enter, CHAR_GAP)]);
        assert_eq!(out, [A, KeyCode::Enter].map(|code| Input::Key(key(code))));
        assert_eq!(burst.finish(), []);
    }

    #[test]
    fn rapid_controls_are_text_until_their_suppression_ends() {
        let codes = [KeyCode::Char('x'), KeyCode::Enter, KeyCode::Tab, B];
        let (mut burst, now, out) = fed(&codes.map(|code| (code, AT_ONCE)));
        assert_eq!(out, []);
        assert_eq!(burst.flush_due(now + IDLE), [Input::Paste("x\n\tb".into())]);
        let enter = key(KeyCode::Enter);
        assert_eq!(burst.key(enter, now + IDLE), []);
        assert_eq!(burst.flush_pending(), [Input::Paste("\n".into())]);
        assert_eq!(burst.key(enter, now + 2 * SUPPRESS), [Input::Key(enter)]);
        assert_eq!(burst.finish(), []);
    }

    /// A focus change only flushes; an explicit paste or a shortcut also ends
    /// the suppression.
    #[test]
    fn a_boundary_delivers_what_is_pending_first() {
        let enter = key(KeyCode::Enter);
        let (mut burst, now, _) = fed(&[(A, AT_ONCE), (B, AT_ONCE)]);
        assert_eq!(burst.finish(), [Input::Paste("ab".into())]);
        assert_eq!(burst.key(enter, now), [Input::Key(enter)]);

        let (mut burst, now, _) = fed(&[(A, AT_ONCE)]);
        let shortcut = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        let delivered = [key(A), shortcut].map(Input::Key);
        assert_eq!(burst.key(shortcut, now), delivered);
        assert_eq!(burst.key(enter, now), [Input::Key(enter)]);

        let (mut burst, now, _) = fed(&[(A, AT_ONCE)]);
        assert_eq!(burst.flush_pending(), [Input::Key(key(A))]);
        assert_eq!(burst.flush_pending(), []);
        assert_eq!(burst.key(enter, now), []);
        assert_eq!(burst.finish(), [Input::Paste("\n".into())]);
    }

    #[test]
    fn chunks_are_bounded_without_ending_control_suppression() {
        let count = CHUNK_BYTES;
        let codes = [KeyCode::Char('λ')].repeat(count);
        let codes: Vec<_> = (codes.into_iter().chain([KeyCode::Tab]))
            .map(|code| (code, AT_ONCE))
            .collect();
        let (mut burst, _, mut out) = fed(&codes);
        out.extend(burst.finish());
        assert!(out.len() > 1);
        let mut text = String::new();
        for input in out {
            let Input::Paste(chunk) = input else {
                panic!("{input:?} is a key")
            };
            assert!(chunk.len() <= CHUNK_BYTES + 3);
            text.push_str(&chunk);
        }
        assert_eq!(text, format!("{}\t", "λ".repeat(count)));
    }
}
