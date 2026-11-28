//! Classifies a raw terminal output stream: new text, line feeds, carriage
//! returns without a line feed (spinners, progress bars) and cursor positioning
//! (TUI redraws). Along the way it tracks the terminal modes the program
//! switches on, so they can be reset at exit.
//!
//! This is a heuristic over the byte stream. A virtual screen that sounds only
//! for cells that actually changed is planned to replace it.

use std::time::Instant;

use crate::echo::Echo;
use crate::terminal::TerminalModes;

/// At most this many CSI parameters are kept; later ones are ignored.
const MAX_CSI_PARAMS: usize = 32;
/// Longest OSC payload that is checked for a termtick command.
const MAX_OSC: usize = 32;

/// A private OSC sequence that tells an outer termtick to stay silent, sent by a
/// nested `--demo` or `--preview` that plays its own sounds. Terminals ignore it.
pub const QUIET_ON: &[u8] = b"\x1b]7770;termtick-quiet=1\x07";
/// Ends `QUIET_ON`.
pub const QUIET_OFF: &[u8] = b"\x1b]7770;termtick-quiet=0\x07";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
  Ground,
  Escape,
  Csi,
  /// OSC, DCS, APC, PM and SOS: string sequences ended by BEL or ST (`ESC \`).
  Str,
  /// An ESC inside a string: ST if `\` follows, otherwise a new sequence.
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
  /// The last character of new text, as a Unicode code point.
  pub last_char: Option<u32>,
}

/// The CSI sequence being parsed.
#[derive(Debug, Default)]
struct Csi {
  /// `<`, `=`, `>` or `?` right after `CSI`.
  private: Option<u8>,
  /// Whether any parameter, private or intermediate byte was seen.
  any: bool,
  intermediate: bool,
  params: Vec<u16>,
  /// The parameter being read; `None` until a digit is seen.
  current: Option<u16>,
}

impl Csi {
  fn byte(&mut self, b: u8) {
    self.any = true;
    match b {
      b'0'..=b'9' => {
        let digit = u16::from(b - b'0');
        self.current = Some(self.current.unwrap_or(0).saturating_mul(10).saturating_add(digit));
      }
      b';' | b':' => self.push(),
      b'<'..=b'?' if self.params.is_empty() && self.current.is_none() && self.private.is_none() => {
        self.private = Some(b);
      }
      0x20..=0x2f => self.intermediate = true,
      _ => {}
    }
  }

  fn push(&mut self) {
    if self.params.len() < MAX_CSI_PARAMS {
      // An empty parameter means "default", written as 0.
      self.params.push(self.current.unwrap_or(0));
    }
    self.current = None;
  }

  fn finish(&mut self) {
    if self.current.is_some() || !self.params.is_empty() {
      self.push();
    }
  }
}

#[derive(Debug)]
pub struct PrintableCounter {
  state: State,
  /// A carriage return was seen; whether it is bare depends on the next byte.
  cr_pending: bool,
  /// After a bare carriage return the line is being rewritten in place (a spinner
  /// or progress bar), so its characters are not new text until the next line
  /// feed or cursor move.
  rewriting_line: bool,
  /// The current escape sequence has an intermediate byte (`ESC ( B`, `ESC # 8`).
  esc_intermediate: bool,
  csi: Csi,
  /// The code point of the character of new text being read; UTF-8
  /// continuation bytes add to it. `None` when the current character isn't new text.
  code: Option<u32>,
  modes: TerminalModes,
  /// The payload of the OSC sequence being read, while it is short enough to be a
  /// termtick command.
  osc: Option<Vec<u8>>,
  /// A nested termtick asked for silence (`QUIET_ON`).
  quiet: bool,
}

impl PrintableCounter {
  pub fn new() -> Self {
    PrintableCounter {
      state: State::Ground,
      cr_pending: false,
      rewriting_line: false,
      esc_intermediate: false,
      csi: Csi::default(),
      code: None,
      modes: TerminalModes::new(),
      osc: None,
      quiet: false,
    }
  }

  /// The terminal modes the program has switched on so far.
  pub fn modes(&self) -> TerminalModes {
    self.modes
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
    let was_quiet = self.quiet;
    for &b in bytes {
      if self.cr_pending && self.state == State::Ground && b != b'\r' {
        self.cr_pending = false;
        if b != b'\n' {
          n.returns += 1;
          self.rewriting_line = true;
        }
      }
      self.step(b, &mut n, echo, now);
    }
    if was_quiet || self.quiet {
      return Counts::default();
    }
    n
  }

  /// An OSC sequence ended; act on it if it is a termtick command.
  fn finish_osc(&mut self) {
    match self.osc.take().as_deref() {
      Some(b"7770;termtick-quiet=1") => self.quiet = true,
      Some(b"7770;termtick-quiet=0") => self.quiet = false,
      _ => {}
    }
  }

  fn step(&mut self, b: u8, n: &mut Counts, echo: &mut Echo, now: Instant) {
    if !(0x80..=0xbf).contains(&b) {
      self.code = None;
    }
    // CAN and SUB abort any sequence; ESC starts a new one from anywhere except
    // inside a string, where it may be the start of ST.
    match (b, self.state) {
      (0x18 | 0x1a, _) => {
        self.state = State::Ground;
        self.osc = None;
        return;
      }
      (0x1b, State::Str) => {
        self.state = State::StrEscape;
        return;
      }
      (0x1b, _) => {
        self.esc_intermediate = false;
        self.state = State::Escape;
        return;
      }
      _ => {}
    }
    self.state = match self.state {
      State::Ground => {
        match b {
          // UTF-8 continuation bytes don't start a new character, but they are
          // part of an echo.
          0x80..=0xbf => {
            echo.take_byte(b, now);
            if let Some(code) = &mut self.code {
              *code = (*code << 6 | u32::from(b & 0x3f)) & 0x1f_ffff;
              n.last_char = Some(*code);
            }
          }
          0x21..=0x7e | 0xc0..=0xff => {
            if !echo.take_byte(b, now) && !self.rewriting_line {
              n.chars += 1;
              let code = lead_bits(b);
              self.code = Some(code);
              n.last_char = Some(code);
            }
          }
          _ => self.control(b, n, echo, now),
        }
        State::Ground
      }
      State::Escape => self.escape(b, n),
      State::Csi => match b {
        0x40..=0x7e => {
          self.csi.finish();
          self.csi_final(b, n);
          State::Ground
        }
        // Controls inside a sequence still take effect.
        0x00..=0x1f => {
          self.control(b, n, echo, now);
          State::Csi
        }
        _ => {
          self.csi.byte(b);
          State::Csi
        }
      },
      State::Str => match b {
        0x07 => {
          self.finish_osc();
          State::Ground
        }
        _ => {
          if let Some(osc) = &mut self.osc {
            if osc.len() < MAX_OSC {
              osc.push(b);
            } else {
              self.osc = None;
            }
          }
          State::Str
        }
      },
      State::StrEscape => match b {
        b'\\' => {
          self.finish_osc();
          State::Ground
        }
        // Not ST: the string ended and a new escape sequence started.
        _ => {
          self.osc = None;
          self.esc_intermediate = false;
          self.escape(b, n)
        }
      },
    };
  }

  /// Line feeds and carriage returns; other C0 controls make no sound.
  fn control(&mut self, b: u8, n: &mut Counts, echo: &mut Echo, now: Instant) {
    match b {
      b'\r' => self.cr_pending = true,
      b'\n' => {
        if !echo.take_newline(now) {
          n.newlines += 1;
        }
        self.rewriting_line = false;
      }
      _ => {}
    }
  }

  /// The byte after ESC (and any intermediate bytes).
  fn escape(&mut self, b: u8, n: &mut Counts) -> State {
    match b {
      0x20..=0x2f => {
        self.esc_intermediate = true;
        return State::Escape;
      }
      _ if self.esc_intermediate => {}
      b'[' => {
        self.csi = Csi::default();
        return State::Csi;
      }
      b']' => {
        self.osc = Some(Vec::new());
        return State::Str;
      }
      b'P' | b'_' | b'^' | b'X' => {
        self.osc = None;
        return State::Str;
      }
      // DECSC / DECRC: save and restore the cursor position.
      b'7' | b'8' => self.cursor_moved(n),
      // DECKPAM / DECKPNM: application or normal keypad.
      b'=' => self.modes.app_keypad = true,
      b'>' => self.modes.app_keypad = false,
      // RIS: full reset, which switches every mode off.
      b'c' => self.modes = TerminalModes::new(),
      _ => {}
    }
    State::Ground
  }

  fn csi_final(&mut self, b: u8, n: &mut Counts) {
    if self.csi.intermediate {
      return;
    }
    let params = &self.csi.params;
    match (self.csi.private, b) {
      // Cursor up/down/forward/back, next/previous line, column, position, row,
      // and relative column and row moves.
      (None, b'A' | b'B' | b'C' | b'D' | b'E' | b'F' | b'G' | b'H' | b'f' | b'd' | b'`' | b'a' | b'e') => {
        self.cursor_moved(n);
      }
      // Plain `CSI s` / `CSI u` save and restore the cursor; with parameters they
      // mean other things (margins, keyboard protocol).
      (None, b's' | b'u') if !self.csi.any => self.cursor_moved(n),
      (Some(b'?'), b'h' | b'l') => {
        for &code in params {
          self.modes.set_private_mode(code, b == b'h');
        }
      }
      // Kitty keyboard protocol: push and pop.
      (Some(b'>'), b'u') => self.modes.kitty_keyboard = self.modes.kitty_keyboard.saturating_add(1),
      (Some(b'<'), b'u') => {
        let count = params.first().copied().filter(|&c| c > 0).unwrap_or(1);
        self.modes.kitty_keyboard = self.modes.kitty_keyboard.saturating_sub(count);
      }
      // xterm modifyOtherKeys: `CSI > 4 ; level m`, level 0 or missing is off.
      (Some(b'>'), b'm') if params.first() == Some(&4) => {
        self.modes.modify_other_keys = params.get(1).is_some_and(|&level| level > 0);
      }
      _ => {}
    }
  }

  fn cursor_moved(&mut self, n: &mut Counts) {
    n.cursor += 1;
    // Text written after a cursor move is placed somewhere new, not over the
    // line a carriage return started rewriting.
    self.rewriting_line = false;
  }
}

/// The code point bits carried by the first byte of a UTF-8 character (all of
/// an ASCII one).
fn lead_bits(b: u8) -> u32 {
  u32::from(match b {
    0x00..=0x7f => b,
    0xc0..=0xdf => b & 0x1f,
    0xe0..=0xef => b & 0x0f,
    _ => b & 0x07,
  })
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
        cursor: 0,
        last_char: Some(u32::from(b'k')),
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
  fn cursor_move_ends_a_line_rewrite() {
    let mut c = PrintableCounter::new();
    let n = c.count(b"\rspin\x1b[5;1Hnew");
    assert_eq!((n.chars, n.returns, n.cursor), (3, 1, 1));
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
    // Not cursor moves: colors, mode switches, keyboard protocol, erase,
    // margins, DECALN.
    assert_eq!(
      c.count(b"\x1b[31m\x1b[?25l\x1b[>1u\x1b[<u\x1b[2K\x1b[1;20s\x1b#8")
        .cursor,
      0
    );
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
    assert_eq!(chars(c.count(b"\x1b]0;title\x1b\\ok")), 2);
  }

  #[test]
  fn escape_inside_a_string_starts_a_new_sequence() {
    let mut c = PrintableCounter::new();
    let n = c.count(b"\x1b]0;title\x1b[31mhello\nmore\n");
    assert_eq!((n.chars, n.newlines), (9, 2));
  }

  #[test]
  fn double_escape_and_cancel_do_not_leak_text() {
    let mut c = PrintableCounter::new();
    assert_eq!(chars(c.count(b"\x1b\x1b[31mab")), 2);
    // CAN aborts the CSI; what follows is text again.
    assert_eq!(chars(c.count(b"\x1b[3\x18xy")), 2);
  }

  #[test]
  fn line_feed_inside_csi_still_counts() {
    let mut c = PrintableCounter::new();
    assert_eq!(c.count(b"\x1b[3\n1m").newlines, 1);
  }

  #[test]
  fn handles_split_sequences_and_utf8() {
    let mut c = PrintableCounter::new();
    assert_eq!(chars(c.count(b"\x1b[3")), 0);
    assert_eq!(chars(c.count(b"8;5;1mab")), 2);
    assert_eq!(chars(c.count("héllo ✓".as_bytes())), 6);
  }

  #[test]
  fn reports_the_last_character_of_new_text() {
    let mut c = PrintableCounter::new();
    let last = |c: &mut PrintableCounter, bytes: &[u8]| c.count(bytes).last_char.and_then(char::from_u32);
    assert_eq!(last(&mut c, b"abc \x1b[0m\n"), Some('c'));
    assert_eq!(last(&mut c, "é ✓ 𝄞".as_bytes()), Some('𝄞'));
    // A character split across reads.
    assert_eq!(last(&mut c, &"ж".as_bytes()[..1]), Some('\u{10}'));
    assert_eq!(last(&mut c, &"ж".as_bytes()[1..]), Some('ж'));
    // Nothing new: spaces, a line rewrite, the echo of typing.
    assert_eq!(last(&mut c, b" \n\r[1/3]"), None);
    let mut echo = Echo::new();
    let now = Instant::now();
    echo.typed(b"q", now);
    assert_eq!(
      PrintableCounter::new().count_with_echo(b"q", &mut echo, now).last_char,
      None
    );
  }

  #[test]
  fn a_nested_termtick_can_ask_for_quiet() {
    let mut c = PrintableCounter::new();
    let mut quiet = QUIET_ON.to_vec();
    quiet.extend_from_slice(b"text\n");
    assert_eq!(c.count(&quiet), Counts::default());
    assert_eq!(c.count(b"more text\n"), Counts::default());
    assert_eq!(c.count(QUIET_OFF), Counts::default());
    assert_eq!(c.count(b"back\n").chars, 4);
    // Other OSC sequences, and ST as the terminator, work as before.
    assert_eq!(c.count(b"\x1b]7770;other\x1b\\ok").chars, 2);
    assert_eq!(c.count(b"\x1b]7770;termtick-quiet=1\x1b\\x").chars, 0);
  }

  #[test]
  fn tracks_modes_the_program_switches_on() {
    let mut c = PrintableCounter::new();
    c.count(b"\x1b[?1049h\x1b[?25l\x1b[?1002;1006h\x1b[?2004h\x1b[>1u\x1b[>1u\x1b[<u\x1b=\x1b[>4;2m");
    let m = c.modes();
    assert_eq!(m.alt_screen, Some(1049));
    assert!(m.cursor_hidden && m.mouse && m.bracketed_paste && m.app_keypad && m.modify_other_keys);
    assert_eq!(m.kitty_keyboard, 1);
    // Switched off again by the program, or by a full reset.
    c.count(b"\x1b[?1049l\x1b[?25h");
    assert_eq!((c.modes().alt_screen, c.modes().cursor_hidden), (None, false));
    c.count(b"\x1bc");
    assert_eq!(c.modes(), TerminalModes::new());
  }
}
