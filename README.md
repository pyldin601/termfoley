# termtick

[![CI](https://github.com/pyldin601/termtick/actions/workflows/ci.yml/badge.svg)](https://github.com/pyldin601/termtick/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

Film-style sound feedback for your terminal. `termtick` runs a program, such as an AI agent CLI like Claude Code,
Codex or Aider, or just your shell, and plays soft computer-console sounds while it works: blips while text and new
lines stream onto the screen, and a beep when the screen starts redrawing. It sounds like the computer terminals in
old sci-fi films.

You can hear what an agent is doing without watching it: when it streams an answer, when it's busy redrawing its
screen, and when it has gone quiet.

```sh
termtick claude
```

termtick doesn't change anything you see. It sits between your terminal and the program, passes the program's output
through unchanged and only listens.

## Demo

`termtick --demo` plays a scripted sci-fi scene of a hacker breaking into a fictional military network. Turn the sound
on:

<video src="https://github.com/pyldin601/termtick/raw/master/assets/termtick_demo.mp4" controls width="720"></video>

If the player doesn't show, [watch the video here](assets/termtick_demo.mp4).

## Install

### Prebuilt binaries

Download the archive for your system from the [latest release](https://github.com/pyldin601/termtick/releases/latest):

| System | Archive |
|---|---|
| macOS, Apple Silicon | `termtick-<version>-aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `termtick-<version>-x86_64-apple-darwin.tar.gz` |
| Linux, x86_64 | `termtick-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| Linux, arm64 | `termtick-<version>-aarch64-unknown-linux-gnu.tar.gz` |

Unpack it and put `termtick` on your `PATH`, for example:

```sh
tar -xzf termtick-v0.1.0-aarch64-apple-darwin.tar.gz
sudo mv termtick-v0.1.0-aarch64-apple-darwin/termtick /usr/local/bin/
```

Each archive has a `.sha256` checksum next to it. The binaries aren't signed, so if macOS refuses to open one, clear its
quarantine flag with `xattr -d com.apple.quarantine /usr/local/bin/termtick`. The Linux binaries need glibc 2.35 or
newer (Ubuntu 22.04, Debian 12, Fedora 36) and the ALSA runtime library (`libasound.so.2`), which desktop systems have.

### From source

You need Rust 1.88 or newer ([rustup.rs](https://rustup.rs)).

```sh
cargo install --git https://github.com/pyldin601/termtick
```

Or from a clone:

```sh
git clone https://github.com/pyldin601/termtick
cd termtick
cargo install --path .
```

On **Linux**, audio goes through ALSA, so building needs its development headers and `pkg-config`:

```sh
sudo apt install libasound2-dev pkg-config   # Debian, Ubuntu
sudo dnf install alsa-lib-devel pkgconf      # Fedora
```

The built binary links to the ALSA runtime library (`libasound.so.2`). Desktop Linux systems have it; minimal
containers may need the `libasound2` package.

**macOS** needs nothing extra. **Windows** isn't supported yet.

## Usage

```sh
termtick [options] [--] <command> [args...]
termtick [options] --preview
termtick [options] --demo
```

Examples:

```sh
termtick claude                       # Claude Code with sound
termtick codex                        # any other CLI works the same way
termtick --volume 0.2 aider           # quieter
termtick --sound teletype zsh         # a mechanical teleprinter instead of beeps
termtick --preview                    # hear the sounds without running anything
termtick --demo                       # a scripted sci-fi hacking scene
termtick -- ls --color=always         # `--` ends termtick's own options
```

termtick exits with the wrapped program's exit code, or with 128 + the signal number if a signal killed it, the way a
shell reports it.

termtick sets `TERMTICK=1` for the program it runs. A termtick started inside it, for example from a shell that
already runs in termtick, runs its command directly, so the sounds don't play twice and the outer termtick's options
apply. A nested `--preview` or `--demo` plays its own sounds and asks the outer termtick to stay quiet meanwhile.

### Options

| Option | Values | Default | What it does |
|---|---|---|---|
| `--sound <name>` | `blip`, `teletype`, `click` | `blip` | Sound for new text. |
| `--newline <name>` | `char`, `beep`, `trill`, `low`, `chirp`, `double`, `thunk`, `none` | `char` | Sound for a new line. `char` plays the text sound for the line feed or carriage return code, like any other character. |
| `--wave <name>` | `console`, `sine`, `square`, `triangle`, `saw`, `pulse` | `console` | Waveform of the `trill` and `low` newline sounds. |
| `--cursor <name>` | `pulse`, `none` | `pulse` | Sound played once when a program starts moving the cursor, as in a screen redraw. |
| `--volume <0-1>` | number | `0.35` | Loudness. `0` turns sound off; termtick then only passes output through. |
| `--preview` | | | Plays a short simulated session with the chosen sounds, then exits. |
| `--demo` | | | Plays a scripted scene of a hacker breaking into a fictional military network, about 45 seconds. The hacker's typing is skipped like your own echo, so it stays silent. |
| `-h`, `--help` | | | Shows help. |
| `-V`, `--version` | | | Shows the version. |

### What you hear

| Event in the output | Default sound |
|---|---|
| New text | Short pure-tone blips at 4.3–5.7 kHz, at most 20 per second, evenly spaced, a little louder when text arrives faster. The character's code picks the blip, so the same character always sounds the same; text faster than that plays its latest character. |
| Line feed | A blip like any other character, picked by its code (10): a long blip at 5.34 kHz. |
| Carriage return without a line feed (spinners, progress bars) | The same for code 13: a short blip at 4.45 kHz. With `--newline beep`, the cursor beep a little lower (4.98 kHz for a line feed, 5.16 kHz for a carriage return); `trill` plays 1.62 and 1.8 kHz; the other `--newline` sounds play the carriage return one octave higher. |
| Cursor movement (TUI redraws) | One metallic 5.3 kHz beep when a burst of cursor movement starts. A burst ends after 250 ms of quiet. |
| Your own typing | Nothing. The echo of what you type is skipped. |

All sounds are synthesized in code when termtick starts. There are no audio files, and nothing is sampled from a film
or a game.

## How it works

1. **Pseudo-terminal.** termtick starts the program in a pseudo-terminal
   ([portable-pty](https://crates.io/crates/portable-pty)), switches your terminal to raw mode and forwards
   keystrokes, output and window resizes. It keeps track of the terminal modes the program switches on (alternate
   screen, hidden cursor, mouse reporting, bracketed paste, keyboard protocols). When the program exits, even after a
   crash, termtick switches off exactly the ones that are still on and restores your terminal. If termtick itself
   gets SIGTERM, SIGHUP, SIGINT or SIGQUIT, it hangs up the program's process group, then sends SIGTERM and SIGKILL if
   the program is still running 2 seconds later.
2. **Classifying output.** A small state machine reads the output byte by byte. It skips escape sequences and sorts
   what's left into new text, line feeds, carriage returns without a line feed, and cursor-positioning sequences.
   Characters that rewrite a line after a bare carriage return count as an in-place update, not new text.
3. **Skipping your echo.** termtick remembers what you type for up to a second and skips it when the program echoes
   it back, character by character. Output from the program itself still sounds while you type. A redraw that moves the
   cursor within 150 ms of a keystroke, such as a TUI redrawing its input box, stays silent.
4. **Audio.** One audio thread ([rodio](https://crates.io/crates/rodio)) keeps the output device open and plays sounds
   synthesized into memory at startup, so each one starts with low latency. There are 12 blips (6 pitches, short and
   long), and character code `c` plays blip `c % 12`, so neighboring letters step up in pitch. Nothing is random:
   the same output always sounds the same. If there's no audio device, termtick keeps working silently.

## Limitations

- **Full-screen TUIs redraw a lot.** Programs like Claude Code redraw parts of their screen many times a second.
  termtick can't yet tell redrawn text from new text, so redraws can trigger blips. The planned fix is a virtual
  screen that sounds only for cells that actually changed.
- **No Windows support yet.** That needs ConPTY.
- termtick needs to run in a real terminal; it doesn't work with stdin redirected from a file or pipe.

## Roadmap

- A virtual screen ([vt100](https://crates.io/crates/vt100)) so only real changes make sound.
- Sounds for errors, for finishing and for waiting on your input.
- A config file, and sound packs (original sounds only).
- A different timbre per agent, so you can tell several parallel agents apart by ear.
- Windows via ConPTY.

## Contributing

Issues and pull requests are welcome. Before you open a pull request, run:

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Any new sounds must be original: synthesized or recorded by you, not taken from films, games or other products.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as
defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
