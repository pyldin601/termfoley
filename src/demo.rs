//! `termtick --demo`: a scripted scene of a hacker breaking into an abstract
//! military network, to show off every sound. The scene's output goes through
//! the same classifier as a real program's, and the hacker's keystrokes go
//! through echo matching, so the typing stays silent just like your own.
//!
//! All names in the scene are made up.

use std::io::{Stdout, Write};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::audio::Activity;
use crate::echo::Echo;
use crate::printable::PrintableCounter;

const GREEN: &str = "\x1b[32m";
const BRIGHT: &str = "\x1b[1;32m";
const DIM: &str = "\x1b[2;32m";
const AMBER: &str = "\x1b[1;33m";
const RED: &str = "\x1b[1;31m";
const RESET: &str = "\x1b[0m";
const PROMPT: &str = "\x1b[1;32mghost@relay-9\x1b[0m:\x1b[32m~\x1b[0m$ ";

/// Output speeds in characters per second.
const FAST: u64 = 900;
const NORMAL: u64 = 350;
const SLOW: u64 = 60;

/// Milliseconds between the hacker's keystrokes, cycled; spaces take a little longer.
const RHYTHM: [u64; 8] = [95, 60, 140, 75, 115, 55, 150, 85];

/// "OBSIDIAN" in a figlet-style font, one glyph per letter.
const BANNER: [[&str; 5]; 8] = [
  ["  ___  ", " / _ \\ ", "| | | |", "| |_| |", " \\___/ "],
  [" ____  ", "| __ ) ", "|  _ \\ ", "| |_) |", "|____/ "],
  [" ____  ", "/ ___| ", "\\___ \\ ", " ___) |", "|____/ "],
  [" ___ ", "|_ _|", " | | ", " | | ", "|___|"],
  [" ____  ", "|  _ \\ ", "| | | |", "| |_| |", "|____/ "],
  [" ___ ", "|_ _|", " | | ", " | | ", "|___|"],
  ["    _    ", "   / \\   ", "  / _ \\  ", " / ___ \\ ", "/_/   \\_\\"],
  [" _   _ ", "| \\ | |", "|  \\| |", "| |\\  |", "|_| \\_|"],
];

const MASTER_KEY: [u8; 16] = [
  0x9f, 0x3c, 0x77, 0xa1, 0xe0, 0x4b, 0xd2, 0xc9, 0x5e, 0x18, 0x6a, 0xf4, 0x02, 0xbb, 0x91, 0x3d,
];

fn sleep(ms: u64) {
  thread::sleep(Duration::from_millis(ms));
}

/// Deterministic pseudo-random bytes for hex dumps and scrambled key digits.
struct Noise(u32);

impl Noise {
  fn byte(&mut self) -> u8 {
    self.0 ^= self.0 << 13;
    self.0 ^= self.0 >> 17;
    self.0 ^= self.0 << 5;
    (self.0 >> 24) as u8
  }
}

struct Scene {
  activity: Activity,
  counter: PrintableCounter,
  echo: Echo,
  out: Stdout,
  keystroke: usize,
  noise: Noise,
}

impl Scene {
  /// Writes program output and sounds it.
  fn emit(&mut self, bytes: &[u8]) -> Result<()> {
    self.out.write_all(bytes)?;
    self.out.flush()?;
    let counts = self.counter.count_with_echo(bytes, &mut self.echo, Instant::now());
    self.activity.add(counts);
    Ok(())
  }

  /// Program output at about `chars_per_s`, a few characters per write.
  fn print(&mut self, text: &str, chars_per_s: u64) -> Result<()> {
    let chunk = (chars_per_s / 100).max(1) as usize;
    for part in text.as_bytes().chunks(chunk) {
      self.emit(part)?;
      sleep(1000 * part.len() as u64 / chars_per_s);
    }
    Ok(())
  }

  fn line(&mut self, text: &str, chars_per_s: u64) -> Result<()> {
    self.print(&format!("{text}{RESET}\n"), chars_per_s)
  }

  /// One keystroke: recorded as typing, then echoed the way a terminal would.
  fn key(&mut self, b: u8, echoed: bool) -> Result<()> {
    self.echo.typed(&[b], Instant::now());
    self.activity.input();
    if echoed {
      self.emit(&[b])?;
    }
    let pause = RHYTHM[self.keystroke % RHYTHM.len()] + if b == b' ' { 70 } else { 0 };
    self.keystroke += 1;
    sleep(pause);
    Ok(())
  }

  /// The hacker types `text` and presses Enter. Hidden input (a passphrase) isn't echoed.
  fn type_line(&mut self, text: &str, echoed: bool) -> Result<()> {
    for &b in text.as_bytes() {
      self.key(b, echoed)?;
    }
    self.key(b'\r', false)?;
    // The terminal echoes Enter as a line feed.
    self.emit(b"\n")?;
    sleep(250);
    Ok(())
  }

  /// A shell prompt, a moment of thought, then a command.
  fn command(&mut self, text: &str) -> Result<()> {
    self.emit(PROMPT.as_bytes())?;
    sleep(700);
    self.type_line(text, true)
  }

  /// A progress bar redrawn in place with carriage returns.
  fn progress(&mut self, label: &str, steps: usize, step_ms: u64) -> Result<()> {
    const WIDTH: usize = 24;
    for i in 0..=steps {
      let filled = WIDTH * i / steps;
      let bar = format!("{}{}", "#".repeat(filled), ".".repeat(WIDTH - filled));
      self.emit(format!("\r{GREEN}{label} [{bar}] {:3}%{RESET}", 100 * i / steps).as_bytes())?;
      sleep(step_ms);
    }
    self.emit(b"\n")
  }

  /// A spinner redrawn in place with carriage returns.
  fn spinner(&mut self, label: &str, frames: usize) -> Result<()> {
    for i in 0..frames {
      let c = ['|', '/', '-', '\\'][i % 4];
      self.emit(format!("\r{AMBER}[{c}]{RESET} {label}").as_bytes())?;
      sleep(90);
    }
    self.emit(format!("\r{GREEN}[*]{RESET} {label}\n").as_bytes())
  }

  fn hex_dump(&mut self, lines: usize) -> Result<()> {
    let mut addr = 0x7f3a_1000u32;
    for i in 0..lines {
      let bytes: Vec<u8> = if i == 0 {
        b"OBSIDIAN-7-AUTH\0".to_vec()
      } else {
        (0..16).map(|_| self.noise.byte()).collect()
      };
      let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
      let ascii: String = bytes
        .iter()
        .map(|&b| if b.is_ascii_graphic() { b as char } else { '.' })
        .collect();
      let text = format!(
        "{DIM}  {addr:08x}  {}  {}  |{ascii}|",
        hex[..8].join(" "),
        hex[8..].join(" ")
      );
      self.line(&text, FAST)?;
      addr += 16;
    }
    Ok(())
  }

  /// One row of the key panel: revealed bytes in bright green, the rest scrambling.
  fn key_row(&mut self, row: usize, revealed: usize) -> String {
    let segment = &MASTER_KEY[row * 4..row * 4 + 4];
    let digits: Vec<String> = segment
      .iter()
      .enumerate()
      .map(|(i, &b)| {
        if row * 4 + i < revealed {
          format!("{BRIGHT}{b:02X}{RESET}")
        } else {
          format!("{DIM}{:02X}{RESET}", self.noise.byte())
        }
      })
      .collect();
    let state = if revealed >= row * 4 + 4 {
      format!("{BRIGHT}LOCKED{RESET}")
    } else {
      format!("{AMBER}SOLVING{RESET}")
    };
    format!(
      "  {GREEN}KEY SEGMENT {}{RESET}  [ {} ]  {state}",
      (b'A' + row as u8) as char,
      digits.join(" ")
    )
  }

  /// A four-line panel redrawn in place by moving the cursor up, like a TUI.
  fn crack_key(&mut self) -> Result<()> {
    let rows = MASTER_KEY.len() / 4;
    for row in 0..rows {
      let text = self.key_row(row, 0);
      self.line(&text, FAST)?;
    }
    let frames = MASTER_KEY.len() * 2;
    for frame in 1..=frames {
      let mut redraw = format!("\x1b[{rows}F");
      for row in 0..rows {
        redraw += &format!("\x1b[2K{}\n", self.key_row(row, frame / 2));
      }
      self.emit(redraw.as_bytes())?;
      sleep(85);
    }
    Ok(())
  }

  fn play(&mut self) -> Result<()> {
    // Clear the screen: a redraw, so it starts with the cursor sound.
    self.emit(b"\x1b[2J\x1b[H")?;
    sleep(600);
    self.line(
      &format!("{DIM}[relay-9] secure shell 4.2 -- onion route active (3 hops)"),
      NORMAL,
    )?;
    sleep(500);

    self.command("uplink --target node7.obsidian.mil --port 4471")?;
    self.line(&format!("{GREEN}[*]{RESET} resolving relay chain"), NORMAL)?;
    for (hop, host, ms) in [
      (1, "kestrel.relay.94", 12),
      (2, "vantablack.exit.11", 37),
      (3, "node7.obsidian.mil", 81),
    ] {
      self.line(&format!("{DIM}    hop {hop}  {host:<22} ok  {ms:>3} ms"), NORMAL)?;
      sleep(180);
    }
    self.progress("[*] opening uplink   ", 20, 70)?;
    self.line(
      &format!("{GREEN}[+]{RESET} uplink established, channel sealed (lattice-4096)"),
      NORMAL,
    )?;
    sleep(600);

    self.emit(b"\n")?;
    for row in 0..5 {
      let text: String = BANNER.iter().map(|glyph| glyph[row]).collect();
      self.line(&format!("{BRIGHT}   {text}"), FAST)?;
    }
    self.line(
      &format!("{GREEN}   STRATEGIC DEFENSE NETWORK  //  NODE 7  //  CLASSIFIED"),
      NORMAL,
    )?;
    self.line(
      &format!("{DIM}   unauthorized access is an offense under directive 41-c"),
      NORMAL,
    )?;
    self.emit(b"\n")?;
    sleep(500);

    self.print(&format!("{GREEN}operator id:{RESET} "), NORMAL)?;
    self.type_line("ghost", true)?;
    self.print(&format!("{GREEN}passphrase:{RESET} "), NORMAL)?;
    self.type_line("swordfish", false)?;
    self.spinner("verifying credentials", 14)?;
    self.line(
      &format!("{RED}ACCESS DENIED{RESET}  attempt 1 of 3, lockout in 120 s"),
      SLOW,
    )?;
    sleep(900);

    self.command("run breach.ko --vector 9 --quiet")?;
    self.line(
      &format!("{GREEN}[*]{RESET} injecting payload into auth daemon (pid 1187)"),
      NORMAL,
    )?;
    self.hex_dump(10)?;
    self.line(
      &format!("{GREEN}[*]{RESET} reconstructing master key from memory image"),
      NORMAL,
    )?;
    self.crack_key()?;
    let key: Vec<String> = MASTER_KEY
      .chunks(4)
      .map(|c| c.iter().map(|b| format!("{b:02X}")).collect())
      .collect();
    self.line(
      &format!("{GREEN}[+]{RESET} master key {BRIGHT}{}", key.join("-")),
      NORMAL,
    )?;
    sleep(500);

    self.emit(b"\n")?;
    for text in [
      "   +----------------------------------+",
      "   |     >>>  ACCESS GRANTED  <<<     |",
      "   +----------------------------------+",
    ] {
      self.line(&format!("{BRIGHT}{text}"), FAST)?;
    }
    self.line(&format!("{GREEN}   welcome, commander. clearance level: OMEGA"), SLOW)?;
    self.emit(b"\n")?;
    sleep(700);

    self.command("list --assets")?;
    self.line(
      &format!("{BRIGHT}  ID     ASSET                    STATUS     SECTOR"),
      NORMAL,
    )?;
    for (id, asset, status, sector) in [
      ("OB-01", "orbital array alpha", "ARMED", "12-N"),
      ("OB-02", "orbital array beta", "ARMED", "12-S"),
      ("GL-07", "glacier silo complex", "STANDBY", "04-E"),
      ("SK-13", "skyhook relay", "ONLINE", "09-W"),
      ("DP-21", "deep pulse sonar grid", "ONLINE", "31-S"),
      ("VX-00", "project vortex", "SEALED", "??-?"),
    ] {
      self.line(&format!("{GREEN}  {id}  {asset:<24} {status:<10} {sector}"), NORMAL)?;
    }
    sleep(700);

    self.command("disarm --all")?;
    self.print(&format!("{AMBER}[!]{RESET} stand down 6 assets? (y/n) "), NORMAL)?;
    self.type_line("y", true)?;
    self.progress("[*] disarming        ", 24, 90)?;
    self.line(&format!("{GREEN}[+]{RESET} all assets standing down"), NORMAL)?;
    sleep(400);
    self.line(
      &format!("{RED}[!] TRACE DETECTED{RESET}  origin triangulation at 64%"),
      SLOW,
    )?;
    sleep(300);

    self.command("wipe --logs && exit")?;
    self.progress("[*] wiping logs      ", 16, 60)?;
    self.line(
      &format!("{DIM}connection to node7.obsidian.mil closed. nobody was here."),
      NORMAL,
    )?;
    self.emit(RESET.as_bytes())?;
    Ok(())
  }
}

/// Plays the scene, sounding it through `activity`.
pub fn run(activity: &Activity) -> Result<()> {
  let mut scene = Scene {
    activity: activity.clone(),
    counter: PrintableCounter::new(),
    echo: Echo::new(),
    out: std::io::stdout(),
    keystroke: 0,
    noise: Noise(0x2f6b_9a41),
  };
  let result = scene.play();
  // Whatever happened, leave the terminal's colors as they were.
  let _ = scene.out.write_all(RESET.as_bytes());
  let _ = scene.out.flush();
  result
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_hackers_typing_is_silent() {
    let mut counter = PrintableCounter::new();
    let mut echo = Echo::new();
    let now = Instant::now();
    // Each keystroke is recorded, then echoed, exactly as `Scene::key` does.
    for &b in b"uplink --target node7.obsidian.mil --port 4471" {
      echo.typed(&[b], now);
      assert_eq!(
        counter.count_with_echo(&[b], &mut echo, now).chars,
        0,
        "{:?}",
        b as char
      );
    }
    echo.typed(b"\r", now);
    assert_eq!(counter.count_with_echo(b"\n", &mut echo, now).newlines, 0);
    // The program's own output still sounds.
    let n = counter.count_with_echo(b"[*] resolving relay chain\n", &mut echo, now);
    assert_eq!((n.chars, n.newlines), (22, 1));
  }
}
