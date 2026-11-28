//! Counts printable characters in a raw terminal byte stream, skipping escape
//! sequences. Milestone 1 heuristic; a virtual screen diff replaces it later.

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
  /// Visible non-space characters.
  pub chars: usize,
  /// Line feeds.
  pub newlines: usize,
}

#[derive(Debug)]
pub struct PrintableCounter {
  state: State,
}

impl PrintableCounter {
  pub fn new() -> Self {
    PrintableCounter { state: State::Ground }
  }

  /// Counts printable characters and line feeds in `bytes`. State carries over
  /// between calls, so sequences split across reads are handled.
  pub fn count(&mut self, bytes: &[u8]) -> Counts {
    let mut n = Counts::default();
    for &b in bytes {
      self.state = match self.state {
        State::Ground => match b {
          0x1b => State::Escape,
          // UTF-8 continuation bytes don't start a new character.
          0x80..=0xbf => State::Ground,
          0x21..=0x7e | 0xc0..=0xff => {
            n.chars += 1;
            State::Ground
          }
          b'\n' => {
            n.newlines += 1;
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
        newlines: 2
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
}
