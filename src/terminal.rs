//! Puts the real terminal into raw mode and guarantees it is restored on normal
//! exit, panic and termination signals.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

static RAW: AtomicBool = AtomicBool::new(false);

/// Modes a crashed TUI may leave on. Each is a no-op when already off.
const SAFE_RESET: &[u8] = b"\x1b[?25h\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[<u";
/// Leaves the alternate screen; only sent when the child did not exit cleanly.
const LEAVE_ALT_SCREEN: &[u8] = b"\x1b[?1049l";

pub fn enter_raw() -> std::io::Result<()> {
  crossterm::terminal::enable_raw_mode()?;
  RAW.store(true, Ordering::SeqCst);
  let default_hook = std::panic::take_hook();
  std::panic::set_hook(Box::new(move |info| {
    restore(false);
    default_hook(info);
  }));
  Ok(())
}

/// Restores cooked mode. Safe to call more than once. `child_exited_cleanly` is false
/// when the child was killed by a signal and may have left the alternate screen on.
pub fn restore(child_exited_cleanly: bool) {
  if RAW.swap(false, Ordering::SeqCst) {
    let mut out = std::io::stdout();
    if !child_exited_cleanly {
      let _ = out.write_all(LEAVE_ALT_SCREEN);
    }
    let _ = out.write_all(SAFE_RESET);
    let _ = out.flush();
    let _ = crossterm::terminal::disable_raw_mode();
  }
}
