mod audio;
mod echo;
mod printable;
mod terminal;

use std::io::{Read, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use signal_hook::consts::{SIGHUP, SIGTERM, SIGWINCH};
use signal_hook::iterator::Signals;

const USAGE: &str = "usage: termtick [options] [--] <command> [args...]
       termtick [--sound <name>] --preview

Runs <command> in a pseudo-terminal and plays soft ticks while it prints text.

Options:
  --sound <name>     blip (default), teletype or click
  --newline <name>   sound for a new line: trill (default), low, chirp, double,
                     thunk, none
  --wave <name>      waveform of the trill and low newline sounds: console
                     (default), sine, square, triangle, saw, pulse
  --cursor <name>    sound played once when the cursor starts moving (a screen
                     redraw): pulse (default), none
                     A carriage return without a new line plays the newline
                     sound one octave higher.
  --volume <0-1>     loudness, default 0.35; 0 turns sound off
  --preview          play a few seconds of the chosen sound and exit

Example: termtick claude";

struct Options {
  volume: f32,
  sound: audio::Sound,
  newline: audio::Newline,
  wave: audio::Wave,
  cursor: audio::Cursor,
  preview: bool,
  command: Vec<String>,
}

fn parse_args() -> Result<Options> {
  let mut args = std::env::args().skip(1);
  let mut volume = 0.35;
  let mut sound = audio::Sound::Blip;
  let mut newline = audio::Newline::Trill;
  let mut wave = audio::Wave::Console;
  let mut cursor = audio::Cursor::Pulse;
  let mut preview = false;
  let mut command = Vec::new();
  while let Some(arg) = args.next() {
    match arg.as_str() {
      "-h" | "--help" => {
        println!("{USAGE}");
        std::process::exit(0);
      }
      "-V" | "--version" => {
        println!("termtick {}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
      }
      "--volume" => {
        let v = args.next().context("--volume needs a value")?;
        volume = v.parse::<f32>().context("--volume must be a number")?.clamp(0.0, 1.0);
      }
      "--sound" => {
        let name = args.next().context("--sound needs a value")?;
        sound = audio::Sound::parse(&name)
          .with_context(|| format!("unknown sound `{name}`; choose one of: {}", audio::Sound::NAMES))?;
      }
      "--newline" => {
        let name = args.next().context("--newline needs a value")?;
        newline = audio::Newline::parse(&name)
          .with_context(|| format!("unknown newline sound `{name}`; choose one of: {}", audio::Newline::NAMES))?;
      }
      "--wave" => {
        let name = args.next().context("--wave needs a value")?;
        wave = audio::Wave::parse(&name)
          .with_context(|| format!("unknown waveform `{name}`; choose one of: {}", audio::Wave::NAMES))?;
      }
      "--cursor" => {
        let name = args.next().context("--cursor needs a value")?;
        cursor = audio::Cursor::parse(&name)
          .with_context(|| format!("unknown cursor sound `{name}`; choose one of: {}", audio::Cursor::NAMES))?;
      }
      "--preview" => preview = true,
      "--" => {
        command.extend(args.by_ref());
      }
      _ => {
        command.push(arg);
        command.extend(args.by_ref());
      }
    }
  }
  if command.is_empty() && !preview {
    bail!("{USAGE}");
  }
  Ok(Options {
    volume,
    sound,
    newline,
    wave,
    cursor,
    preview,
    command,
  })
}

fn terminal_size() -> PtySize {
  let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
  PtySize {
    rows,
    cols,
    pixel_width: 0,
    pixel_height: 0,
  }
}

/// Repeats `frame` every 80 ms for `ms`, like a spinner or a TUI redraw loop.
fn preview_frames(activity: &audio::Activity, frame: printable::Counts, ms: u64) {
  for _ in 0..ms / 80 {
    activity.add(frame);
    thread::sleep(Duration::from_millis(80));
  }
}

/// Plays the chosen sounds against a simulated agent: a screen redraw, a
/// carriage-return spinner, lines of streaming text, then another redraw.
fn preview(opts: &Options) -> Result<i32> {
  let activity = audio::Activity::new();
  let handle = audio::start(
    activity.clone(),
    opts.volume.max(0.05),
    opts.sound,
    opts.newline,
    opts.wave,
    opts.cursor,
  )
  .context("no audio output")?;
  let name = |d: &dyn std::fmt::Debug| format!("{d:?}").to_lowercase();
  println!(
    "termtick: previewing sound `{}`, newline `{}`, wave `{}`, cursor `{}`",
    name(&opts.sound),
    name(&opts.newline),
    name(&opts.wave),
    name(&opts.cursor)
  );
  let redraw = printable::Counts {
    cursor: 2,
    ..Default::default()
  };
  let spinner = printable::Counts {
    returns: 1,
    ..Default::default()
  };
  let text = printable::Counts {
    chars: 4,
    ..Default::default()
  };
  let line_feed = printable::Counts {
    newlines: 1,
    ..Default::default()
  };
  preview_frames(&activity, redraw, 1000);
  thread::sleep(Duration::from_millis(500));
  preview_frames(&activity, spinner, 1200);
  thread::sleep(Duration::from_millis(400));
  // Line lengths in characters; text streams at roughly 250 characters per second.
  for (i, len) in [48usize, 22, 63, 35, 57, 12, 41, 70].into_iter().enumerate() {
    for _ in 0..len / 4 {
      activity.add(text);
      thread::sleep(Duration::from_millis(16));
    }
    activity.add(line_feed);
    thread::sleep(Duration::from_millis(if i % 3 == 2 { 600 } else { 160 }));
  }
  preview_frames(&activity, redraw, 800);
  thread::sleep(Duration::from_millis(300));
  activity.stop();
  let _ = handle.join();
  Ok(0)
}

fn run() -> Result<i32> {
  let opts = parse_args()?;
  if opts.preview {
    return preview(&opts);
  }

  let pty = native_pty_system();
  let pair = pty.openpty(terminal_size()).context("failed to open a pseudo-terminal")?;

  let mut cmd = CommandBuilder::new(&opts.command[0]);
  cmd.args(&opts.command[1..]);
  // portable-pty defaults to the home directory; keep the caller's directory.
  if let Ok(cwd) = std::env::current_dir() {
    cmd.cwd(cwd);
  }
  let mut child = pair
    .slave
    .spawn_command(cmd)
    .with_context(|| format!("failed to start `{}`", opts.command[0]))?;
  // Close our copy of the slave so reads hit EOF once the child is gone.
  drop(pair.slave);

  let mut reader = pair.master.try_clone_reader().context("failed to read from the pty")?;
  let mut writer = pair.master.take_writer().context("failed to write to the pty")?;
  let master = pair.master;

  let activity = audio::Activity::new();
  let audio_thread = if opts.volume > 0.0 {
    audio::start(
      activity.clone(),
      opts.volume,
      opts.sound,
      opts.newline,
      opts.wave,
      opts.cursor,
    )
  } else {
    None
  };

  let mut signals = Signals::new([SIGWINCH, SIGTERM, SIGHUP]).context("failed to install signal handlers")?;
  let mut killer = child.clone_killer();

  terminal::enter_raw().context("failed to switch the terminal to raw mode")?;

  // What the user typed, so its echo in the output can be skipped.
  let echo = Arc::new(Mutex::new(echo::Echo::new()));

  // Child output -> our stdout, counting printable characters for the ticker.
  let (done_tx, done_rx) = mpsc::channel::<()>();
  {
    let activity = activity.clone();
    let echo = echo.clone();
    thread::spawn(move || {
      let mut stdout = std::io::stdout().lock();
      let mut counter = printable::PrintableCounter::new();
      let mut buf = [0u8; 16 * 1024];
      loop {
        match reader.read(&mut buf) {
          Ok(0) | Err(_) => break,
          Ok(n) => {
            if stdout.write_all(&buf[..n]).and_then(|_| stdout.flush()).is_err() {
              break;
            }
            let counts = match echo.lock() {
              Ok(mut echo) => counter.count_with_echo(&buf[..n], &mut echo, Instant::now()),
              Err(_) => counter.count_with_echo(&buf[..n], &mut echo::Echo::new(), Instant::now()),
            };
            activity.add(counts);
          }
        }
      }
      let _ = done_tx.send(());
    });
  }

  // Our stdin -> child. This thread blocks on read and is abandoned at exit.
  let input_activity = activity.clone();
  thread::spawn(move || {
    let mut stdin = std::io::stdin().lock();
    let mut buf = [0u8; 4096];
    loop {
      match stdin.read(&mut buf) {
        Ok(0) | Err(_) => break,
        Ok(n) => {
          // Record before forwarding so the echo that follows is already expected.
          if let Ok(mut echo) = echo.lock() {
            echo.typed(&buf[..n], Instant::now());
          }
          input_activity.input();
          if writer.write_all(&buf[..n]).and_then(|_| writer.flush()).is_err() {
            break;
          }
        }
      }
    }
  });

  // Resize forwarding and termination signals.
  thread::spawn(move || {
    for sig in signals.forever() {
      match sig {
        SIGWINCH => {
          let _ = master.resize(terminal_size());
        }
        _ => {
          let _ = killer.kill();
        }
      }
    }
  });

  let status = child.wait().context("failed to wait for the child process")?;
  // Let the last output drain; a grandchild may keep the pty open, so don't wait forever.
  let _ = done_rx.recv_timeout(Duration::from_millis(500));

  terminal::restore(status.signal().is_none());
  activity.stop();
  if let Some(handle) = audio_thread {
    let _ = handle.join();
  }
  Ok(status.exit_code() as i32)
}

fn main() {
  let code = match run() {
    Ok(code) => code,
    Err(err) => {
      terminal::restore(false);
      eprintln!("termtick: {err:#}");
      1
    }
  };
  std::process::exit(code);
}
