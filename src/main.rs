//! termtick: runs a program in a pseudo-terminal and plays film-style computer
//! sounds while it prints.

mod audio;
mod demo;
mod echo;
mod printable;
mod terminal;

use std::ffi::{CStr, OsString};
use std::io::{ErrorKind, IsTerminal, Read, Write};
use std::os::unix::process::CommandExt;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use portable_pty::{CommandBuilder, ExitStatus, PtySize, native_pty_system};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGWINCH};
use signal_hook::iterator::Signals;

const USAGE: &str = "\
usage: termtick [options] [--] <command> [args...]
       termtick [options] --preview
       termtick [options] --demo

Runs <command> in a pseudo-terminal and plays soft computer sounds while it
prints: blips for new text and new lines, and a beep when the screen starts
redrawing.

Options:
  --sound <name>     sound for new text: blip (default), teletype, click
  --newline <name>   sound for a new line: char (default, a blip like any other
                     character), beep, trill, low, chirp, double, thunk, none
  --wave <name>      waveform of the trill and low sounds: console (default),
                     sine, square, triangle, saw, pulse
  --cursor <name>    sound when the cursor starts moving: pulse (default), none
  --volume <0-1>     loudness, default 0.35; 0 turns sound off
  --preview          play a short demo of the chosen sounds and exit
  --demo             play a scripted sci-fi hacking scene with the sounds
  -h, --help         show this help
  -V, --version      show the version

Example: termtick claude";

/// Set in the environment of programs termtick runs, so a termtick started inside
/// one knows another is already sounding its output.
const NESTED_VAR: &str = "TERMTICK";

/// After a termination signal the program gets this long to exit before the
/// next, stronger signal is sent.
const KILL_GRACE: Duration = Duration::from_secs(2);
/// How long to wait for the last output after the program exits; a background
/// process may keep the pseudo-terminal open indefinitely.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// Process group of the running program, for the panic hook; 0 when none.
static CHILD_PGID: AtomicI32 = AtomicI32::new(0);

struct Options {
  volume: f32,
  sound: audio::Sound,
  newline: audio::Newline,
  wave: audio::Wave,
  cursor: audio::Cursor,
  preview: bool,
  demo: bool,
  command: Vec<OsString>,
}

/// Reads the value of option `name` and parses it with `parse`; `names` lists
/// the accepted values for the error message.
fn named<T>(
  args: &mut impl Iterator<Item = OsString>,
  name: &str,
  names: &str,
  parse: fn(&str) -> Option<T>,
) -> Result<T> {
  let value = args.next().with_context(|| format!("{name} needs a value"))?;
  let value = value.to_string_lossy();
  parse(&value).with_context(|| format!("unknown value `{value}` for {name}; choose one of: {names}"))
}

fn parse_args() -> Result<Options> {
  let mut args = std::env::args_os().skip(1);
  let mut opts = Options {
    volume: 0.35,
    sound: audio::Sound::Blip,
    newline: audio::Newline::Char,
    wave: audio::Wave::Console,
    cursor: audio::Cursor::Pulse,
    preview: false,
    demo: false,
    command: Vec::new(),
  };
  while let Some(arg) = args.next() {
    // Options are ASCII; anything else (including non-UTF-8) starts the command.
    let Some(flag) = arg.to_str() else {
      opts.command.push(arg);
      break;
    };
    match flag {
      "-h" | "--help" => {
        println!("{USAGE}");
        std::process::exit(0);
      }
      "-V" | "--version" => {
        println!("termtick {}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
      }
      "--volume" => {
        let value = args.next().context("--volume needs a value")?;
        let value = value
          .to_str()
          .and_then(|v| v.parse::<f32>().ok())
          .filter(|v| v.is_finite());
        opts.volume = value.context("--volume must be a number from 0 to 1")?.clamp(0.0, 1.0);
      }
      "--sound" => opts.sound = named(&mut args, flag, audio::Sound::NAMES, audio::Sound::parse)?,
      "--newline" => opts.newline = named(&mut args, flag, audio::Newline::NAMES, audio::Newline::parse)?,
      "--wave" => opts.wave = named(&mut args, flag, audio::Wave::NAMES, audio::Wave::parse)?,
      "--cursor" => opts.cursor = named(&mut args, flag, audio::Cursor::NAMES, audio::Cursor::parse)?,
      "--preview" => opts.preview = true,
      "--demo" => opts.demo = true,
      "--" => break,
      other if other.starts_with('-') && other.len() > 1 => {
        bail!("unknown option `{other}` (put `--` before a command that starts with `-`)\n\n{USAGE}");
      }
      _ => {
        opts.command.push(arg);
        break;
      }
    }
  }
  opts.command.extend(args);
  if opts.preview && opts.demo {
    bail!("choose either --preview or --demo");
  }
  if (opts.preview || opts.demo) && !opts.command.is_empty() {
    bail!("--preview and --demo don't run a command");
  }
  if !opts.preview && !opts.demo && opts.command.is_empty() {
    bail!("{USAGE}");
  }
  Ok(opts)
}

fn terminal_size() -> PtySize {
  let (cols, rows) = crossterm::terminal::size()
    .ok()
    .filter(|&(cols, rows)| cols > 0 && rows > 0)
    .unwrap_or((80, 24));
  PtySize {
    rows,
    cols,
    pixel_width: 0,
    pixel_height: 0,
  }
}

fn start_audio(activity: &audio::Activity, opts: &Options) -> Result<thread::JoinHandle<()>> {
  audio::start(
    activity.clone(),
    opts.volume,
    opts.sound,
    opts.newline,
    opts.wave,
    opts.cursor,
  )
}

/// Repeats `frame` every 80 ms for `ms`, like a spinner or a TUI redraw loop.
fn preview_frames(activity: &audio::Activity, frame: printable::Counts, ms: u64) {
  for _ in 0..ms / 80 {
    activity.add(frame);
    thread::sleep(Duration::from_millis(80));
  }
}

/// Prints nothing, but sounds `text` as if a program printed it at `chars_per_s`,
/// a few characters per write.
fn preview_text(activity: &audio::Activity, counter: &mut printable::PrintableCounter, text: &str, chars_per_s: u64) {
  let mut echo = echo::Echo::new();
  let chunk = if chars_per_s > 50 { 4 } else { 1 };
  for part in text.as_bytes().chunks(chunk) {
    activity.add(counter.count_with_echo(part, &mut echo, Instant::now()));
    thread::sleep(Duration::from_millis(1000 * chunk as u64 / chars_per_s));
  }
}

/// Plays the chosen sounds against a simulated program: a screen redraw, a
/// carriage-return spinner, a slowly printed line, lines of streaming text, then
/// another redraw.
fn preview(opts: &Options) -> Result<i32> {
  if opts.volume == 0.0 {
    bail!("--preview with --volume 0 would be silent");
  }
  let activity = audio::Activity::new();
  let handle = start_audio(&activity, opts)?;
  let name = |d: &dyn std::fmt::Debug| format!("{d:?}").to_lowercase();
  println!(
    "termtick: previewing sound `{}`, newline `{}`, wave `{}`, cursor `{}`",
    name(&opts.sound),
    name(&opts.newline),
    name(&opts.wave),
    name(&opts.cursor)
  );
  let counts = |newlines, returns, cursor| printable::Counts {
    newlines,
    returns,
    cursor,
    ..Default::default()
  };
  let mut counter = printable::PrintableCounter::new();
  preview_frames(&activity, counts(0, 0, 2), 1000);
  thread::sleep(Duration::from_millis(500));
  preview_frames(&activity, counts(0, 1, 0), 1200);
  thread::sleep(Duration::from_millis(400));
  // Each character has its own blip, which is easiest to hear in slow text: the
  // same twelve letters twice.
  preview_text(&activity, &mut counter, "abcdefghijkl abcdefghijkl\n", 10);
  thread::sleep(Duration::from_millis(600));
  // Streaming text, at about 250 characters per second.
  let lines = [
    "Reading the configuration and the three files it refers to.",
    "All checks passed.",
    "Updated two functions and added a test for the empty case,",
    "then ran the whole test suite again.",
    "Done.",
    "Next: a virtual screen, so redraws stay quiet.",
  ];
  for (i, line) in lines.into_iter().enumerate() {
    preview_text(&activity, &mut counter, &format!("{line}\n"), 250);
    thread::sleep(Duration::from_millis(if i % 3 == 2 { 600 } else { 160 }));
  }
  preview_frames(&activity, counts(0, 0, 2), 800);
  thread::sleep(Duration::from_millis(300));
  activity.stop();
  let _ = handle.join();
  Ok(0)
}

/// Plays the scripted hacking scene with the chosen sounds. With `--volume 0` it
/// plays silently.
fn demo(opts: &Options) -> Result<i32> {
  let activity = audio::Activity::new();
  let handle = if opts.volume > 0.0 {
    Some(start_audio(&activity, opts)?)
  } else {
    None
  };
  let result = demo::run(&activity);
  // Let the last sounds finish.
  thread::sleep(Duration::from_millis(400));
  activity.stop();
  if let Some(handle) = handle {
    let _ = handle.join();
  }
  result.map(|()| 0)
}

/// Sends `signal` to the program's whole process group. The program runs in its
/// own session, so its pid is the group id.
fn signal_child_group(pgid: i32, signal: i32) {
  if pgid > 0 {
    // SAFETY: kill(2) has no memory-safety preconditions.
    unsafe {
      libc::kill(-pgid, signal);
    }
  }
}

/// Maps the signal description portable-pty reports (from strsignal(3)) back to
/// its number.
fn signal_number(description: &str) -> Option<i32> {
  if let Some(n) = description.strip_prefix("Signal ").and_then(|n| n.parse().ok()) {
    return Some(n);
  }
  (1..65).find(|&n| {
    // SAFETY: strsignal returns null or a NUL-terminated string that stays valid
    // until the next call; the result is copied before that.
    let name = unsafe { libc::strsignal(n) };
    !name.is_null() && unsafe { CStr::from_ptr(name) }.to_string_lossy() == description
  })
}

/// The exit code a shell would report: the program's own, or 128 + the signal
/// number if a signal killed it.
fn exit_code(status: &ExitStatus) -> i32 {
  match status.signal() {
    None => i32::try_from(status.exit_code()).unwrap_or(1),
    Some(description) => signal_number(description).map_or(1, |n| 128 + n),
  }
}

/// If any thread panics, restore the terminal and stop the program: a broken
/// termtick must not leave the terminal in raw mode or the program running.
fn install_panic_hook() {
  let default_hook = std::panic::take_hook();
  std::panic::set_hook(Box::new(move |info| {
    terminal::restore();
    signal_child_group(CHILD_PGID.load(Ordering::SeqCst), libc::SIGHUP);
    default_hook(info);
    std::process::exit(101);
  }));
}

/// Whether this termtick runs inside another one.
fn nested() -> bool {
  std::env::var_os(NESTED_VAR).is_some_and(|v| !v.is_empty())
}

/// Keeps an outer termtick quiet while a nested `--preview` or `--demo` plays its
/// own sounds, so they don't play twice. Ends the quiet on drop and on termination
/// signals.
struct OuterQuiet {
  nested: bool,
}

impl OuterQuiet {
  fn new() -> Result<Self> {
    let nested = nested();
    if nested {
      write_stdout(printable::QUIET_ON);
    }
    let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP]).context("failed to install signal handlers")?;
    thread::spawn(move || {
      if let Some(signal) = signals.forever().next() {
        if nested {
          write_stdout(printable::QUIET_OFF);
        }
        // The demo may have been in the middle of a color.
        write_stdout(b"\x1b[0m\n");
        std::process::exit(128 + signal);
      }
    });
    Ok(OuterQuiet { nested })
  }
}

impl Drop for OuterQuiet {
  fn drop(&mut self) {
    if self.nested {
      write_stdout(printable::QUIET_OFF);
    }
  }
}

fn write_stdout(bytes: &[u8]) {
  let mut stdout = std::io::stdout().lock();
  let _ = stdout.write_all(bytes).and_then(|_| stdout.flush());
}

fn run() -> Result<i32> {
  let opts = parse_args()?;
  if opts.preview {
    let _quiet = OuterQuiet::new()?;
    return preview(&opts);
  }
  if opts.demo {
    let _quiet = OuterQuiet::new()?;
    return demo(&opts);
  }
  if nested() {
    // The outer termtick already sounds this program's output: just run it.
    let err = std::process::Command::new(&opts.command[0])
      .args(&opts.command[1..])
      .exec();
    return Err(err).with_context(|| format!("failed to start `{}`", opts.command[0].to_string_lossy()));
  }
  // Raw mode and keyboard forwarding need a real terminal; check before starting
  // the program so it is never left running without one.
  if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
    bail!("stdin and stdout must be a terminal");
  }

  let activity = audio::Activity::new();
  let audio_thread = if opts.volume > 0.0 {
    match start_audio(&activity, &opts) {
      Ok(handle) => Some(handle),
      Err(err) => {
        eprintln!("termtick: {err:#}; running silently");
        None
      }
    }
  } else {
    None
  };
  let sound_on = audio_thread.is_some();

  let pty = native_pty_system();
  let pair = pty
    .openpty(terminal_size())
    .context("failed to open a pseudo-terminal")?;
  let mut cmd = CommandBuilder::new(&opts.command[0]);
  cmd.args(&opts.command[1..]);
  cmd.env(NESTED_VAR, "1");
  // portable-pty defaults to the home directory; keep the caller's directory.
  if let Ok(cwd) = std::env::current_dir() {
    cmd.cwd(cwd);
  }
  let mut child = pair
    .slave
    .spawn_command(cmd)
    .with_context(|| format!("failed to start `{}`", opts.command[0].to_string_lossy()))?;
  // Close our copy of the slave so reads hit EOF once the program is gone.
  drop(pair.slave);
  let pgid = child.process_id().and_then(|pid| i32::try_from(pid).ok()).unwrap_or(0);
  CHILD_PGID.store(pgid, Ordering::SeqCst);

  let mut reader = pair.master.try_clone_reader().context("failed to read from the pty")?;
  let mut writer = pair.master.take_writer().context("failed to write to the pty")?;
  let master = pair.master;

  // SIGINT and SIGQUIT can only come from `kill` here: in raw mode Ctrl+C and
  // Ctrl+\ are plain bytes forwarded to the program.
  let mut signals =
    Signals::new([SIGWINCH, SIGTERM, SIGHUP, SIGINT, SIGQUIT]).context("failed to install signal handlers")?;

  install_panic_hook();
  if let Err(err) = terminal::enter_raw() {
    signal_child_group(pgid, libc::SIGHUP);
    return Err(err).context("failed to switch the terminal to raw mode");
  }

  // What the user typed, so its echo in the output can be skipped.
  let echo = Arc::new(Mutex::new(echo::Echo::new()));

  // Program output -> our stdout, classified for the sounds.
  let (done_tx, done_rx) = mpsc::channel::<()>();
  {
    let activity = activity.clone();
    let echo = echo.clone();
    thread::spawn(move || {
      let mut counter = printable::PrintableCounter::new();
      let mut buf = [0u8; 16 * 1024];
      loop {
        let n = match reader.read(&mut buf) {
          Ok(0) => break,
          Ok(n) => n,
          Err(err) if err.kind() == ErrorKind::Interrupted => continue,
          Err(_) => break,
        };
        // Lock stdout only per write: a background process can keep the pty open
        // after the program exits, and this thread must not then hold the lock
        // that restoring the terminal needs.
        let mut stdout = std::io::stdout().lock();
        if stdout.write_all(&buf[..n]).and_then(|_| stdout.flush()).is_err() {
          break;
        }
        drop(stdout);
        let now = Instant::now();
        let counts = match echo.lock() {
          Ok(mut echo) => counter.count_with_echo(&buf[..n], &mut echo, now),
          Err(_) => counter.count_with_echo(&buf[..n], &mut echo::Echo::new(), now),
        };
        terminal::set_modes(counter.modes());
        if sound_on {
          activity.add(counts);
        }
      }
      let _ = done_tx.send(());
    });
  }

  // Our stdin -> program. This thread blocks on read and is abandoned at exit.
  {
    let activity = activity.clone();
    thread::spawn(move || {
      let mut stdin = std::io::stdin().lock();
      let mut buf = [0u8; 4096];
      loop {
        let n = match stdin.read(&mut buf) {
          Ok(0) => break,
          Ok(n) => n,
          Err(err) if err.kind() == ErrorKind::Interrupted => continue,
          Err(_) => break,
        };
        // Record before forwarding so the echo that follows is already expected.
        if let Ok(mut echo) = echo.lock() {
          echo.typed(&buf[..n], Instant::now());
        }
        activity.input();
        if writer.write_all(&buf[..n]).and_then(|_| writer.flush()).is_err() {
          break;
        }
      }
    });
  }

  // Termination: hang up the program's process group, then escalate to SIGTERM
  // and SIGKILL if it is still running after a grace period or another signal.
  let (terminate_tx, terminate_rx) = mpsc::channel::<()>();
  thread::spawn(move || {
    if terminate_rx.recv().is_err() {
      return;
    }
    for signal in [libc::SIGHUP, libc::SIGTERM, libc::SIGKILL] {
      signal_child_group(pgid, signal);
      if let Err(mpsc::RecvTimeoutError::Disconnected) = terminate_rx.recv_timeout(KILL_GRACE) {
        return;
      }
    }
  });

  // Resize forwarding and termination signals.
  thread::spawn(move || {
    for signal in signals.forever() {
      if signal == SIGWINCH {
        let _ = master.resize(terminal_size());
      } else {
        let _ = terminate_tx.send(());
      }
    }
  });

  let status = child.wait().context("failed to wait for the program")?;
  CHILD_PGID.store(0, Ordering::SeqCst);
  let _ = done_rx.recv_timeout(DRAIN_TIMEOUT);

  terminal::restore();
  activity.stop();
  if let Some(handle) = audio_thread {
    let _ = handle.join();
  }
  Ok(exit_code(&status))
}

fn main() {
  let code = match run() {
    Ok(code) => code,
    Err(err) => {
      terminal::restore();
      eprintln!("termtick: {err:#}");
      1
    }
  };
  std::process::exit(code);
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn signal_descriptions_map_back_to_numbers() {
    for n in [libc::SIGHUP, libc::SIGINT, libc::SIGKILL, libc::SIGTERM] {
      // SAFETY: as in `signal_number`; the string is copied right away.
      let description = unsafe { CStr::from_ptr(libc::strsignal(n)) }
        .to_string_lossy()
        .into_owned();
      assert_eq!(signal_number(&description), Some(n), "{description}");
    }
    assert_eq!(signal_number("Signal 42"), Some(42));
    assert_eq!(exit_code(&ExitStatus::with_exit_code(3)), 3);
  }
}
