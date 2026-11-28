//! Classifies a raw terminal byte stream into new text, new lines and in-place
//! line rewrites, skipping escape sequences. Milestone 1 heuristic; a virtual
//! screen diff replaces it later.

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
  /// Line feeds that start a new line.
  pub newlines: usize,
  /// Visible characters written over an existing line (spinners, progress bars,
  /// TUI redraws).
  pub rewrite_chars: usize,
}

/// How the current line rewrite started.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Rewrite {
  Off,
  /// A carriage return without a line feed: ends at the next line feed.
  CarriageReturn,
  /// A cursor-up, erase-line or column jump: a redraw, which may span several
  /// lines, so it lasts until the end of the chunk.
  Cursor,
}

#[derive(Debug)]
pub struct PrintableCounter {
  state: State,
  cr_pending: bool,
  rewrite: Rewrite,
}

impl PrintableCounter {
  pub fn new() -> Self {
    PrintableCounter {
      state: State::Ground,
      cr_pending: false,
      rewrite: Rewrite::Off,
    }
  }

  /// Classifies `bytes`. Escape-sequence state carries over between calls, so
  /// sequences split across reads are handled.
  pub fn count(&mut self, bytes: &[u8]) -> Counts {
    let mut n = Counts::default();
    for &b in bytes {
      if self.state == State::Ground && self.cr_pending {
        self.cr_pending = false;
        if b != b'\n' && self.rewrite == Rewrite::Off {
          self.rewrite = Rewrite::CarriageReturn;
        }
      }
      self.state = match self.state {
        State::Ground => match b {
          0x1b => State::Escape,
          // UTF-8 continuation bytes don't start a new character.
          0x80..=0xbf => State::Ground,
          0x21..=0x7e | 0xc0..=0xff => {
            if self.rewrite == Rewrite::Off {
              n.chars += 1;
            } else {
              n.rewrite_chars += 1;
            }
            State::Ground
          }
          b'\r' => {
            self.cr_pending = true;
            State::Ground
          }
          b'\n' => {
            match self.rewrite {
              Rewrite::Off => n.newlines += 1,
              Rewrite::CarriageReturn => self.rewrite = Rewrite::Off,
              Rewrite::Cursor => {}
            }
            State::Ground
          }
          _ => State::Ground,
        },
        State::Escape => match b {
          b'[' => State::Csi,
          b']' | b'P' | b'_' | b'^' | b'X' => State::Str,
          // Intermediate bytes (e.g. charset selection `ESC ( B`) keep us here.
          0x20..=0x2f => State::Escape,
          _ => State::Ground,
        },
        State::Csi => match b {
          // Erase in line, cursor up, cursor to previous line, column absolute.
          b'K' | b'A' | b'F' | b'G' | b'`' => {
            self.rewrite = Rewrite::Cursor;
            State::Ground
          }
          0x40..=0x7e => State::Ground,
          0x1b => State::Escape,
          _ => State::Csi,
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
    if self.rewrite == Rewrite::Cursor {
      self.rewrite = Rewrite::Off;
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
        rewrite_chars: 0,
      }
    );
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

  #[test]
  fn carriage_return_spinner_is_a_rewrite() {
    let mut c = PrintableCounter::new();
    assert_eq!(chars(c.count(b"Loading.")), 8);
    let spin = c.count(b"\rLoading..");
    assert_eq!((spin.chars, spin.rewrite_chars, spin.newlines), (0, 9, 0));
    // The line feed that ends a progress line finishes the rewrite; it is not new text.
    let done = c.count(b"\rDone\r\nnext");
    assert_eq!((done.chars, done.rewrite_chars, done.newlines), (4, 4, 0));
  }

  #[test]
  fn cursor_redraw_is_a_rewrite_until_chunk_end() {
    let mut c = PrintableCounter::new();
    let redraw = c.count(b"\x1b[2K\x1b[1A\x1b[2K\x1b[Gspin\r\nbox\r\n");
    assert_eq!((redraw.chars, redraw.rewrite_chars, redraw.newlines), (0, 7, 0));
    assert_eq!(chars(c.count(b"text")), 4);
  }
}
