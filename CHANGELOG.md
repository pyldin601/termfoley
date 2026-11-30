# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.3] - 2026-11-30

- The one-line installer asks `Set up shell integration?` instead of starting `foley-shell --setup` on its own.
- Shorter messages from the installer and from `foley-shell --setup`.

## [0.2.2] - 2026-11-29

- `foley-shell --setup` uses colors: questions in bold, shells in cyan, `(current)` and success in green,
  warnings in yellow. Set `NO_COLOR` (or use `TERM=dumb`) for plain text.
- `foley-shell --setup` opens with the termfoley logo.

## [0.2.1] - 2026-11-29

- `foley-shell --setup` marks the shell you use now as `(current)` in its list.

## [0.2.0] - 2026-11-29

- One-line install for macOS and Linux:
  `curl -fsSL https://raw.githubusercontent.com/pyldin601/termfoley/master/install.sh | sh`.
  It picks the right release, checks its checksum and installs into
  `~/.local/bin` without sudo or dotfile edits; running it again upgrades.
- `foley-shell`, a second command meant as a login shell: it runs the shell you
  choose inside `foley` in interactive terminals and runs it directly everywhere
  else. `foley-shell --setup` picks the shell and, only on an explicit yes, makes
  `foley-shell` your login shell. Release archives now contain both commands.
- Renamed from termtick to termfoley. The command is now `foley`, the nesting
  variable `FOLEY` and the release archives `termfoley-<version>-<target>`.
- `--demo`: a scripted sci-fi hacking scene that shows off the sounds, with the
  hacker's typing silent like your own.
- foley inside foley no longer plays every sound twice: the inner one runs its
  command directly (it sees `FOLEY=1`, which foley now sets), and a
  nested `--preview` or `--demo` keeps the outer one quiet while it plays.

## [0.1.0] - 2026-11-28

First public version.

- Runs any command in a pseudo-terminal with transparent pass-through, raw mode
  and window-resize forwarding.
- Tracks the terminal modes the program switches on and resets exactly those at
  exit, including after a crash or a panic.
- On SIGTERM, SIGHUP, SIGINT or SIGQUIT, hangs up the program's process group and
  escalates to SIGTERM and SIGKILL after a grace period.
- Exits with the program's exit code, or 128 + the signal number.
- Synthesized sounds, no audio files: `blip`, `teletype` and `click` for new text,
  each character's code picking its sound, with no randomness;
  `char` (the text sound for the control character's code), `beep`, `trill`,
  `low`, `chirp`, `double` and `thunk` for new lines, some with selectable
  waveforms; a separate sound for carriage returns without a line feed (code 13
  for `char`, 180 Hz up for `beep` and `trill`, an octave up for the others); a one-shot `pulse` when a program starts moving the cursor.
- Skips the terminal echo of your own typing; mutes input-box redraws right
  after a keystroke.
- `--preview` to audition the sounds without running a program.
- Prebuilt binaries for macOS and Linux, x86_64 and arm64.

[Unreleased]: https://github.com/pyldin601/termfoley/compare/v0.2.3...HEAD
[0.2.3]: https://github.com/pyldin601/termfoley/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/pyldin601/termfoley/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/pyldin601/termfoley/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/pyldin601/termfoley/releases/tag/v0.2.0
