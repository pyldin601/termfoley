```text
  __                        _____      .__
_/  |_  ___________  ______/ ____\____ |  |   ____ ___.__.
\   __\/ __ \_  __ \/     \   __\/  _ \|  | _/ __ <   |  |
 |  | \  ___/|  | \/  Y Y  \  | (  <_> )  |_\  ___/\___  |
 |__|  \___  >__|  |__|_|  /__|  \____/|____/\___  > ____|
           \/            \/                      \/\/
```

[![CI](https://github.com/pyldin601/termfoley/actions/workflows/ci.yml/badge.svg)](https://github.com/pyldin601/termfoley/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

Sci-fi computer sounds for your terminal. termfoley wraps any program, such as Claude Code, Codex or your shell, and
blips while text streams in, so you can hear an agent working without watching it. Output passes through unchanged.

```sh
foley claude
```

## Demo

🔊 Unmute the player: the sound is the point.

https://github.com/user-attachments/assets/a151eab7-48af-4edd-8cd1-a31b3a3d068e

## Install

On macOS or Linux (x86_64 or arm64):

```sh
curl -fsSL https://raw.githubusercontent.com/pyldin601/termfoley/master/install.sh | sh
```

The script picks the release for your machine, checks its checksum and installs `foley` and `foley-shell` into
`~/.local/bin`, without sudo. It never edits your dotfiles: if `~/.local/bin` isn't on your `PATH`, it prints the line to
add. Then it asks whether to set up shell integration ([`foley-shell`](#always-on-foley-shell)). Run it again to upgrade; your setup is kept.
`FOLEY_INSTALL_DIR` picks another directory, `FOLEY_VERSION=v0.2.0` a release, and `FOLEY_NO_SETUP=1` skips the setup.

Or download an archive from the [latest release](https://github.com/pyldin601/termfoley/releases/latest), unpack it and
put `foley` and `foley-shell` on your `PATH`:

```sh
tar -xzf termfoley-v0.2.0-aarch64-apple-darwin.tar.gz
mv termfoley-v0.2.0-aarch64-apple-darwin/foley* ~/.local/bin/
```

Or build it with Rust 1.88+:

```sh
cargo install --git https://github.com/pyldin601/termfoley
```

- **macOS:** the binaries aren't signed; if macOS blocks one you downloaded in a browser, run
  `xattr -d com.apple.quarantine ~/.local/bin/foley ~/.local/bin/foley-shell`.
- **Linux:** needs ALSA (`libasound.so.2`, present on desktops) and glibc 2.35+. Building needs
  `libasound2-dev pkg-config` (Debian, Ubuntu) or `alsa-lib-devel pkgconf` (Fedora).
- **Windows** isn't supported yet.

## Usage

```sh
foley claude                # any command, with sound
foley --volume 0.2 codex    # quieter
foley --preview             # hear the sounds
foley --demo                # a scripted sci-fi hacking scene
foley -- ls --color=always  # `--` ends foley's options
```

| Option | Values (default first) | |
|---|---|---|
| `--sound` | `blip`, `teletype`, `click` | Sound for new text. |
| `--newline` | `char`, `beep`, `trill`, `low`, `chirp`, `double`, `thunk`, `none` | Sound for new lines; `char` treats them like any character. |
| `--wave` | `console`, `sine`, `square`, `triangle`, `saw`, `pulse` | Waveform of `trill` and `low`. |
| `--cursor` | `pulse`, `none` | Beep when a screen redraw starts. |
| `--volume` | `0.35`, any number from 0 to 1 | `0` is silent. |

`foley` exits with the program's exit code (128 + signal number if a signal killed it). A foley started inside
another one, which it detects through `FOLEY=1`, just runs its command, so sounds never play twice.

## Always on: foley-shell

`foley-shell` runs your shell inside `foley` in every new terminal. In anything that isn't an interactive terminal,
such as scripts, `scp` or `ssh host command`, it runs the shell directly, so nothing else notices. If `foley` is missing
or can't start, you still get your shell.

```sh
foley-shell --setup
```

Setup asks which shell to run (kept in `~/.config/foley/shell`) and whether to make `foley-shell` your login shell. The
answer defaults to no. On yes it adds `foley-shell` to `/etc/shells` with `sudo` and runs `chsh`. If you'd rather not
change your login shell, set your terminal app's command to `~/.local/bin/foley-shell` instead. Run setup again any time
to pick another shell.

To undo it, switch back to your previous shell, remove the `foley-shell` line from `/etc/shells`, and delete the files:

```sh
chsh -s /bin/zsh
sudo sed -i.bak '/foley-shell/d' /etc/shells
rm ~/.local/bin/foley ~/.local/bin/foley-shell
rm -r ~/.config/foley
```

## What you hear

| In the output | Sound |
|---|---|
| Text | Short pure-tone blips at 4.3–5.7 kHz, up to 20 a second. Each character code has its own blip. |
| New line, carriage return | The blip for code 10 or 13, like any other character. |
| Cursor moves (TUI redraws) | One metallic 5.3 kHz beep per burst of redrawing. |
| Your typing | Nothing: termfoley skips the echo of what you type. |

All sounds are synthesized in code. There are no audio files and nothing sampled from films or games.

## How it works

termfoley runs the program in a pseudo-terminal and reads its output through a small parser that sorts it into text,
line breaks and cursor moves, skipping escape sequences and the echo of your keystrokes. An audio thread plays the
matching sounds with low latency. On exit, even after a crash, termfoley switches off any terminal modes the program
left on, such as the alternate screen, mouse reporting or a hidden cursor.

**Limitations:** full-screen TUIs like Claude Code redraw often, and those redraws can blip too. No Windows support
yet.

**Roadmap:** a virtual screen so only real changes make sound, sounds for errors and for waiting on input, a config
file and sound packs, a different timbre per agent, and Windows support.

## Contributing

Issues and pull requests are welcome. Please run `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and
`cargo test` first. New sounds must be original, not taken from films, games or other products.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option. Unless you
explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in
the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
