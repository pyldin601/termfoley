//! Classifies a raw terminal byte stream: new text, new lines, carriage returns
//! without a line feed (spinners, progress bars) and cursor positioning (TUI
//! redraws). Milestone 1 heuristic; a virtual screen
//! diff replaces it later.

use std::time::Instant;

use crate::echo::Echo;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
  Ground,
  Escape,
  Csi,
  /// OSC, DCS, APC, PM, SOS: string sequences ended by BEL or ST.
  Str,
  StrEscape,
}

/// What a chunk of output printed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
  /// Visible non-space characters of new text.
  pub chars: usize,
  /// Line feeds.
  pub newlines: usize,
  /// Carriage returns not followed by a line feed.
  pub returns: usize,
  /// Cursor-positioning sequences.
  pub cursor: usize,
}

#[derive(Debug)]
pub struct PrintableCounter {
  state: State,
  /// A carriage return was seen; whether it is bare depends on the next byte.
  cr_pending: bool,
  /// After a bare carriage return the line is being rewritten in place (a spinner
  /// or progress bar), so its characters are not new text until the next line feed.
  rewriting_line: bool,
  /// The current CSI sequence has parameters or a private marker (`?`, `>`, ...).
  csi_params: bool,
}

impl PrintableCounter {
  pub fn new() -> Self {
    PrintableCounter {
      state: State::Ground,
      cr_pending: false,
      rewriting_line: false,
      csi_params: false,
    }
  }

  /// Classifies `bytes` without any typed input to match.
  #[cfg(test)]
  pub fn count(&mut self, bytes: &[u8]) -> Counts {
    self.count_with_echo(bytes, &mut Echo::new(), Instant::now())
  }

  /// Classifies `bytes`, skipping characters and line feeds that are the echo of
  /// what the user typed. State carries over between calls, so sequences split
  /// across reads are handled.
  pub fn count_with_echo(&mut self, bytes: &[u8], echo: &mut Echo, now: Instant) -> Counts {
    let mut n = Counts::default();
    for &b in bytes {
      if self.cr_pending && self.state == State::Ground && b != b'\r' {
        self.cr_pending = false;
        if b != b'\n' {
          n.returns += 1;
          self.rewriting_line = true;
        }
      }
      self.state = match self.state {
        State::Ground => match b {
          0x1b => State::Escape,
          // UTF-8 continuation bytes don't start a new character, but they are
          // part of an echo.
          0x80..=0xbf => {
            echo.take_byte(b, now);
            State::Ground
          }
          0x21..=0x7e | 0xc0..=0xff => {
            if !echo.take_byte(b, now) && !self.rewriting_line {
              n.chars += 1;
            }
            State::Ground
          }
          b'\r' => {
            self.cr_pending = true;
            State::Ground
          }
          b'\n' => {
            if !echo.take_newline(now) {
              n.newlines += 1;
            }
            self.rewriting_line = false;
            State::Ground
          }
          _ => State::Ground,
        },
        State::Escape => match b {
          b'[' => {
            self.csi_params = false;
            State::Csi
          }
          // DECSC / DECRC: save and restore the cursor position.
          b'7' | b'8' => {
            n.cursor += 1;
            State::Ground
          }
          b']' | b'P' | b'_' | b'^' | b'X' => State::Str,
          // Intermediate bytes (e.g. charset selection `ESC ( B`) keep us here.
          0x20..=0x2f => State::Escape,
          _ => State::Ground,
        },
        State::Csi => match b {
          // Cursor up/down/forward/back, next/previous line, column, position,
          // row, and relative column/row moves.
          b'A' | b'B' | b'C' | b'D' | b'E' | b'F' | b'G' | b'H' | b'f' | b'd' | b'`' | b'a' | b'e' => {
            n.cursor += 1;
            State::Ground
          }
          // Plain `CSI s` / `CSI u` save and restore the cursor; with parameters or
          // a private marker they mean other things (margins, keyboard protocol).
          b's' | b'u' => {
            if !self.csi_params {
              n.cursor += 1;
            }
            State::Ground
          }
          0x40..=0x7e => State::Ground,
          0x1b => State::Escape,
          _ => {
            self.csi_params = true;
            State::Csi
          }
        },
        State::Str => match b {
          0x07 => State::Ground,
          0x1b => State::StrEscape,
          _ => State::Str,
        },
        State::StrEscape => match b {
          b'\\' => State::Ground,
          _ => State::Str,
        },
      };
    }
    n
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn chars(c: Counts) -> usize {
    c.chars
  }

  #[test]
  fn counts_plain_text_without_spaces() {
    assert_eq!(
      PrintableCounter::new().count(b"hello world\r\nok\n"),
      Counts {
        chars: 12,
        newlines: 2,
        returns: 0,
        cursor: 0
      }
    );
  }

  #[test]
  fn bare_carriage_return_is_counted_and_rewrite_is_not_text() {
    let mut c = PrintableCounter::new();
    let n = c.count(b"\r[1/3]\r[2/3]\r[3/3] done\n");
    assert_eq!((n.chars, n.newlines, n.returns, n.cursor), (0, 1, 3, 0));
    assert_eq!(chars(c.count(b"next line")), 8);
  }

  #[test]
  fn crlf_split_across_reads_is_not_a_bare_return() {
    let mut c = PrintableCounter::new();
    assert_eq!(c.count(b"a\r").returns, 0);
    let n = c.count(b"\nb");
    assert_eq!((n.chars, n.newlines, n.returns), (1, 1, 0));
  }

  #[test]
  fn cursor_moves_are_counted() {
    let mut c = PrintableCounter::new();
    let n = c.count(b"\x1b[2A\x1b[10G\x1b[5;1H\x1b7\x1b8\x1b[s\x1b[u");
    assert_eq!((n.cursor, n.returns), (7, 0));
    // Not cursor moves: colors, mode switches, keyboard protocol, erase.
    assert_eq!(c.count(b"\x1b[31m\x1b[?25l\x1b[>1u\x1b[<u\x1b[2K\x1b[1;20s").cursor, 0);
  }

  #[test]
  fn skips_only_the_echo_of_typed_input() {
    let mut c = PrintableCounter::new();
    let mut echo = Echo::new();
    let now = Instant::now();
    echo.typed("ls é\r".as_bytes(), now);
    // The shell echoes the typed line, then the command prints its output.
    let n = c.count_with_echo("ls é\r\nfile.txt\r\n".as_bytes(), &mut echo, now);
    assert_eq!((n.chars, n.newlines), (8, 1));
  }

  #[test]
  fn skips_csi_and_osc() {
    let mut c = PrintableCounter::new();
    assert_eq!(chars(c.count(b"\x1b[1;31mred\x1b[0m\x1b]0;title\x07!")), 4);
  }

  #[test]
  fn handles_split_sequences_and_utf8() {
    let mut c = PrintableCounter::new();
    assert_eq!(chars(c.count(b"\x1b[3")), 0);
    assert_eq!(chars(c.count(b"8;5;1mab")), 2);
    assert_eq!(chars(c.count("héllo ✓".as_bytes())), 6);
  }
}
