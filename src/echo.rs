//! Remembers what the user typed, so the terminal's echo of it can be skipped
//! character by character instead of muting all output for a while.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Typed characters the program has not echoed within this time are forgotten
/// (password prompts, editor commands and other input that is never echoed).
const ECHO_TTL: Duration = Duration::from_secs(1);
/// Upper bound on remembered bytes, so a large paste can't grow without limit.
const MAX_PENDING: usize = 8192;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Input {
  Ground,
  Escape,
  /// `ESC [` ... final byte: arrow keys, function keys, paste markers.
  Csi,
  /// `ESC O` + one byte: application-mode arrow and function keys.
  Ss3,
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

  /// Records keyboard input. Key escape sequences (arrows, function keys, paste
  /// markers) are never echoed as typed, so they are skipped.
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
          b'[' => Input::Csi,
          b'O' => Input::Ss3,
          // Alt+key and lone escapes.
          _ => Input::Ground,
        },
        Input::Csi => match b {
          0x40..=0x7e => Input::Ground,
          _ => Input::Csi,
        },
        Input::Ss3 => Input::Ground,
      };
    }
    while self.bytes.len() > MAX_PENDING {
      self.bytes.pop_front();
    }
    while self.newlines.len() > MAX_PENDING {
      self.newlines.pop_front();
    }
  }

  fn expire(&mut self, now: Instant) {
    while self.bytes.front().is_some_and(|&(_, t)| now.duration_since(t) > ECHO_TTL) {
      self.bytes.pop_front();
    }
    while self.newlines.front().is_some_and(|&t| now.duration_since(t) > ECHO_TTL) {
      self.newlines.pop_front();
    }
  }

  /// True (and consumed) when output byte `b` is the echo of the next typed byte.
  pub fn take_byte(&mut self, b: u8, now: Instant) -> bool {
    self.expire(now);
    if self.bytes.front().is_some_and(|&(t, _)| t == b) {
      self.bytes.pop_front();
      true
    } else {
      false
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
    assert!(!e.take_byte(b'b', now));
    assert!(e.take_byte(b'a', now));
    assert!(e.take_byte(b'b', now));
    assert!(e.take_byte(b'c', now));
    assert!(!e.take_byte(b'A', now));
    assert!(e.take_newline(now));
    assert!(!e.take_newline(now));
  }

  #[test]
  fn forgets_input_that_is_never_echoed() {
    let mut e = Echo::new();
    let now = Instant::now();
    e.typed(b"secret", now);
    assert!(!e.take_byte(b's', now + Duration::from_millis(1500)));
  }
}
