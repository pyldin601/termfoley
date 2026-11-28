# termtick

Film-style sound feedback for AI agent CLIs. `termtick` runs a command in a pseudo-terminal, passes everything
through unchanged, and plays soft synthesized ticks while new text appears.

```sh
cargo run --release -- claude
cargo run --release -- --volume 0.2 codex
```

Options: `--sound <blip|teletype|click>` (default blip), `--newline <trill|low|chirp|double|thunk|none>` (default trill, two buzzy 900 Hz pulses), `--wave <console|sine|square|triangle|saw|pulse>` (shape of the trill and low sounds, default console), `--cursor <pulse|none>` (a 5.3 kHz beep played once when the cursor starts moving, as in a screen redraw; default pulse). A carriage return without a new line, as in a spinner or progress bar, plays the newline sound one octave higher.
`--volume <0.0-1.0>` (default 0.35, `0` disables audio),
`--preview` to hear the chosen sound without running anything, `--` to end termtick's own options.

## Status

Milestone 1 (macOS, Linux): PTY pass-through, raw mode with restore on exit, panic and SIGTERM/SIGHUP, resize
forwarding, ~20 ticks/s rate-limited ticker. Ticks count printable characters outside escape sequences, so
full-screen TUIs that redraw spinners still tick. The echo of your typing is skipped character by character, so
other output still sounds while you type. A redraw (output that moves the cursor) within 150 ms of a keystroke counts
as a TUI redrawing its input box and stays silent.

Next: a virtual screen (`vt100`) so only changed cells tick; sounds for errors, finishing and waiting for input;
sound packs (original sounds only); config file; Windows via ConPTY; per-agent timbres.
