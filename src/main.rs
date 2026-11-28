mod audio;
mod printable;
mod terminal;

use std::io::{Read, Write};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use signal_hook::consts::{SIGHUP, SIGTERM, SIGWINCH};
use signal_hook::iterator::Signals;

const USAGE: &str = "usage: termtick [--volume <0.0-1.0>] [--] <command> [args...]

Runs <command> in a pseudo-terminal and plays soft ticks while it prints text.
Example: termtick claude";

struct Options {
  volume: f32,
  command: Vec<String>,
}

fn parse_args() -> Result<Options> {
  let mut args = std::env::args().skip(1);
  let mut volume = 0.35;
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
      "--" => {
        command.extend(args.by_ref());
      }
      _ => {
        command.push(arg);
        command.extend(args.by_ref());
      }
    }
  }
  if command.is_empty() {
    bail!("{USAGE}");
  }
  Ok(Options { volume, command })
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

fn run() -> Result<i32> {
  let opts = parse_args()?;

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
    audio::start(activity.clone(), opts.volume)
  } else {
    None
  };

  let mut signals = Signals::new([SIGWINCH, SIGTERM, SIGHUP]).context("failed to install signal handlers")?;
  let mut killer = child.clone_killer();

  terminal::enter_raw().context("failed to switch the terminal to raw mode")?;

  // Child output -> our stdout, counting printable characters for the ticker.
  let (done_tx, done_rx) = mpsc::channel::<()>();
  {
    let activity = activity.clone();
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
            activity.add(counter.count(&buf[..n]));
          }
        }
      }
      let _ = done_tx.send(());
    });
  }

  // Our stdin -> child. This thread blocks on read and is abandoned at exit.
  thread::spawn(move || {
    let mut stdin = std::io::stdin().lock();
    let mut buf = [0u8; 4096];
    loop {
      match stdin.read(&mut buf) {
        Ok(0) | Err(_) => break,
        Ok(n) => {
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
