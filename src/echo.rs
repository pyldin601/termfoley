//! Remembers what the user typed, so the terminal's echo of it can be skipped
//! character by character instead of muting all output for a while.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Typed characters the program has not echoed within this time are forgotten
/// (password prompts, editor commands and other input that is never echoed).
const ECHO_TTL: Duration = Duration::from_secs(1);
/// A typed Enter is echoed as a line feed right away or not at all (raw-mode
/// programs never echo it), so it is forgotten sooner, before it can swallow an
/// unrelated line feed.
const NEWLINE_TTL: Duration = Duration::from_millis(250);
/// How far ahead in the typed bytes an echo may be found. Bytes skipped over were
/// not echoed (hotkeys, for example) and are dropped.
const LOOKAHEAD: usize = 4;
/// Upper bound on remembered bytes, so a large paste can't grow without limit.
const MAX_PENDING: usize = 8192;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Input {
  Ground,
  Escape,
  /// `ESC [` ... final byte: arrow keys, function keys, paste markers, focus
  /// and SGR mouse reports.
  Csi {
    params: bool,
  },
  /// `ESC O` + one byte: application-mode arrow and function keys.
  Ss3,
  /// The three payload bytes of an X10 mouse report (`ESC [ M b x y`).
  Skip(u8),
  /// OSC, DCS and APC replies from the terminal (color queries, version reports).
  Str,
  StrEscape,
}

#[derive(Debug)]
pub struct Echo {
  bytes: VecDeque<(u8, Instant)>,
  newlines: VecDeque<Instant>,
  input: Input,
}

impl Echo {
  pub fn new() -> Self {
    Echo {
      bytes: VecDeque::new(),
      newlines: VecDeque::new(),
      input: Input::Ground,
    }
  }

  /// Records keyboard input. Key sequences (arrows, function keys, paste
  /// markers) and replies the terminal sends on stdin are never echoed as
  /// typed, so they are skipped.
  pub fn typed(&mut self, input: &[u8], now: Instant) {
    for &b in input {
      self.input = match self.input {
        Input::Ground => match b {
          0x1b => Input::Escape,
          0x21..=0x7e | 0x80..=0xff => {
            self.bytes.push_back((b, now));
            Input::Ground
          }
          b'\r' | b'\n' => {
            self.newlines.push_back(now);
            Input::Ground
          }
          _ => Input::Ground,
        },
        Input::Escape => match b {
          b'[' => Input::Csi { params: false },
          b'O' => Input::Ss3,
          b']' | b'P' | b'_' => Input::Str,
          // Alt+key and lone escapes.
          _ => Input::Ground,
        },
        Input::Csi { params } => match b {
          b'M' if !params => Input::Skip(3),
          0x40..=0x7e => Input::Ground,
          _ => Input::Csi { params: true },
        },
        Input::Ss3 => Input::Ground,
        Input::Skip(1) => Input::Ground,
        Input::Skip(left) => Input::Skip(left - 1),
        Input::Str => match b {
          0x07 => Input::Ground,
          0x1b => Input::StrEscape,
          _ => Input::Str,
        },
        Input::StrEscape => match b {
          b'\\' => Input::Ground,
          _ => Input::Str,
        },
      };
    }
    // A lone Esc key arrives in a read of its own; don't let it turn the next
    // key into Alt+key.
    if self.input == Input::Escape {
      self.input = Input::Ground;
    }
    while self.bytes.len() > MAX_PENDING {
      self.bytes.pop_front();
    }
    while self.newlines.len() > MAX_PENDING {
      self.newlines.pop_front();
    }
  }

  fn expire(&mut self, now: Instant) {
    while self
      .bytes
      .front()
      .is_some_and(|&(_, t)| now.duration_since(t) > ECHO_TTL)
    {
      self.bytes.pop_front();
    }
    while self
      .newlines
      .front()
      .is_some_and(|&t| now.duration_since(t) > NEWLINE_TTL)
    {
      self.newlines.pop_front();
    }
  }

  /// True (and consumed) when output byte `b` is the echo of one of the next
  /// few typed bytes.
  pub fn take_byte(&mut self, b: u8, now: Instant) -> bool {
    self.expire(now);
    match self.bytes.iter().take(LOOKAHEAD).position(|&(t, _)| t == b) {
      Some(i) => {
        self.bytes.drain(..=i);
        true
      }
      None => false,
    }
  }

  /// True (and consumed) when an output line feed is the echo of a typed Enter.
  pub fn take_newline(&mut self, now: Instant) -> bool {
    self.expire(now);
    self.newlines.pop_front().is_some()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn matches_typed_bytes_in_order_and_skips_key_sequences() {
    let mut e = Echo::new();
    let now = Instant::now();
    // "ab", an arrow key, a bracketed paste of "c", Enter.
    e.typed(b"ab\x1b[A\x1b[200~c\x1b[201~\r", now);
    assert!(e.take_byte(b'a', now));
    assert!(e.take_byte(b'b', now));
    assert!(e.take_byte(b'c', now));
    assert!(!e.take_byte(b'A', now));
    assert!(e.take_newline(now));
    assert!(!e.take_newline(now));
  }

  #[test]
  fn a_byte_that_is_never_echoed_does_not_block_the_rest() {
    let mut e = Echo::new();
    let now = Instant::now();
    e.typed(b"xab", now);
    assert!(e.take_byte(b'a', now));
    assert!(e.take_byte(b'b', now));
    assert!(!e.take_byte(b'x', now));
  }

  #[test]
  fn forgets_input_that_is_never_echoed() {
    let mut e = Echo::new();
    let now = Instant::now();
    e.typed(b"secret\r", now);
    assert!(!e.take_newline(now + Duration::from_millis(300)));
    assert!(!e.take_byte(b's', now + Duration::from_millis(1500)));
  }

  #[test]
  fn lone_escape_does_not_swallow_the_next_key() {
    let mut e = Echo::new();
    let now = Instant::now();
    e.typed(b"\x1b", now);
    e.typed(b"q", now);
    assert!(e.take_byte(b'q', now));
  }

  #[test]
  fn terminal_replies_are_not_typing() {
    let mut e = Echo::new();
    let now = Instant::now();
    // An X10 mouse report, an OSC color reply and a focus-in report.
    e.typed(b"\x1b[M #!\x1b]11;rgb:0000/0000/0000\x1b\\\x1b[I", now);
    for b in *b" #!11;rgb:0/I" {
      assert!(!e.take_byte(b, now), "recorded {:?}", b as char);
    }
  }
}
