//! Puts the real terminal into raw mode, keeps track of the terminal modes the
//! wrapped program switches on, and restores both when termtick exits.

use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static RAW: AtomicBool = AtomicBool::new(false);
/// The modes the program has switched on so far, as seen in its output.
static MODES: Mutex<TerminalModes> = Mutex::new(TerminalModes::new());

/// Terminal modes a program can switch on and may leave on if it crashes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TerminalModes {
  /// The DEC private mode used to enter the alternate screen (1049, 1047 or 47).
  pub alt_screen: Option<u16>,
  pub cursor_hidden: bool,
  pub bracketed_paste: bool,
  pub mouse: bool,
  pub focus_events: bool,
  /// DECCKM: arrow keys send application sequences.
  pub app_cursor_keys: bool,
  /// DECKPAM: the keypad sends application sequences.
  pub app_keypad: bool,
  /// xterm modifyOtherKeys (`CSI > 4 ; n m`).
  pub modify_other_keys: bool,
  /// Entries pushed onto the kitty keyboard protocol stack (`CSI > flags u`).
  pub kitty_keyboard: u16,
}

impl TerminalModes {
  pub const fn new() -> Self {
    TerminalModes {
      alt_screen: None,
      cursor_hidden: false,
      bracketed_paste: false,
      mouse: false,
      focus_events: false,
      app_cursor_keys: false,
      app_keypad: false,
      modify_other_keys: false,
      kitty_keyboard: 0,
    }
  }

  /// Applies `CSI ? <code> h` (`on`) or `CSI ? <code> l`.
  pub fn set_private_mode(&mut self, code: u16, on: bool) {
    match code {
      1 => self.app_cursor_keys = on,
      25 => self.cursor_hidden = !on,
      47 | 1047 | 1049 => self.alt_screen = on.then_some(code),
      // Tracking modes switch mouse reporting on and off; encodings only matter
      // while tracking is on, and are reset together with it.
      1000 | 1002 | 1003 => self.mouse = on,
      1005 | 1006 | 1015 => self.mouse |= on,
      1004 => self.focus_events = on,
      2004 => self.bracketed_paste = on,
      _ => {}
    }
  }

  /// The escape sequences that switch every mode in `self` back off.
  pub fn reset_sequence(&self) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(code) = self.alt_screen {
      out.extend_from_slice(format!("\x1b[?{code}l").as_bytes());
    }
    if self.cursor_hidden {
      out.extend_from_slice(b"\x1b[?25h");
    }
    if self.mouse {
      out.extend_from_slice(b"\x1b[?1006l\x1b[?1015l\x1b[?1005l\x1b[?1003l\x1b[?1002l\x1b[?1000l");
    }
    if self.focus_events {
      out.extend_from_slice(b"\x1b[?1004l");
    }
    if self.bracketed_paste {
      out.extend_from_slice(b"\x1b[?2004l");
    }
    if self.app_cursor_keys {
      out.extend_from_slice(b"\x1b[?1l");
    }
    if self.app_keypad {
      out.extend_from_slice(b"\x1b>");
    }
    if self.modify_other_keys {
      out.extend_from_slice(b"\x1b[>4m");
    }
    if self.kitty_keyboard > 0 {
      out.extend_from_slice(format!("\x1b[<{}u", self.kitty_keyboard).as_bytes());
    }
    out
  }
}

/// Records the modes the program has switched on, for [`restore`].
pub fn set_modes(modes: TerminalModes) {
  if let Ok(mut m) = MODES.lock() {
    *m = modes;
  }
}

pub fn enter_raw() -> std::io::Result<()> {
  crossterm::terminal::enable_raw_mode()?;
  RAW.store(true, Ordering::SeqCst);
  Ok(())
}

/// Switches off the modes the program left on, resets text attributes and
/// leaves raw mode. Does nothing unless raw mode is on, so it is safe to call
/// more than once and from a panic hook.
pub fn restore() {
  if RAW.swap(false, Ordering::SeqCst) {
    let modes = MODES.lock().map(|m| *m).unwrap_or_default();
    let mut out = std::io::stdout();
    let _ = out.write_all(&modes.reset_sequence());
    let _ = out.write_all(b"\x1b[0m");
    let _ = out.flush();
    let _ = crossterm::terminal::disable_raw_mode();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn resets_only_modes_that_are_on() {
    assert_eq!(TerminalModes::new().reset_sequence(), b"");
    let mut m = TerminalModes::new();
    m.set_private_mode(1049, true);
    m.set_private_mode(25, false);
    m.set_private_mode(2004, true);
    m.set_private_mode(2004, false);
    m.kitty_keyboard = 2;
    assert_eq!(m.reset_sequence(), b"\x1b[?1049l\x1b[?25h\x1b[<2u");
  }

  #[test]
  fn mouse_stays_on_until_its_tracking_mode_is_off() {
    let mut m = TerminalModes::new();
    m.set_private_mode(1002, true);
    m.set_private_mode(1006, true);
    // Turning off only the SGR encoding leaves tracking on.
    m.set_private_mode(1006, false);
    assert!(m.mouse);
    m.set_private_mode(1002, false);
    assert!(!m.mouse);
  }
}
