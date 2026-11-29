# One-line installer and `foley-shell` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Install termfoley with one `curl … | sh` and offer `foley-shell`, a login shell that runs the chosen shell
inside `foley`.

**Architecture:** `foley-shell` is a second binary (std + libc) whose decisions are pure functions over a `Facts`
struct, with a thin `main` that gathers facts and `exec`s. `install.sh` is a short POSIX script that downloads,
verifies and installs, then hands over to `foley-shell --setup`. CI packages the archive like the release workflow does
and runs the installer against it.

**Tech Stack:** Rust 2024 (MSRV 1.88), `libc`, POSIX sh, GitHub Actions.

**Spec:** `docs/superpowers/specs/2026-11-29-install-script-design.md`

## Global Constraints

- Rust 2024, MSRV 1.88; rustfmt 2-space, 120 columns; `cargo clippy --all-targets -- -D warnings` clean.
- `foley-shell` uses only `std` and `libc`, never spawns and waits, never links audio or pty code.
- `install.sh`: POSIX sh (dash and macOS `/bin/sh`), `set -eu`, all work in functions, `main "$@"` on the last line,
  2-space indent, shellcheck clean, about 60–100 lines, no `jq`, no GitHub API, no sudo, no dotfile edits.
- Default install dir `$HOME/.local/bin`, override `FOLEY_INSTALL_DIR`; also `FOLEY_VERSION`, `FOLEY_ARCHIVE`,
  `FOLEY_NO_SETUP`.
- Config file `$XDG_CONFIG_HOME/foley/shell`, else `~/.config/foley/shell` (unset or empty XDG).
- Login-shell question defaults to no; only `y`/`yes` (any case) is yes.
- `foley` itself does not change.

## Review Focus

- Config with a trailing newline, spaces, or CRLF: still accepted (trim). Test in Task 1.
- Config pointing at a symlink to `foley-shell` (for example `~/bin/fs -> foley-shell`): rejected by canonical
  comparison. Test in Task 1.
- `foley-shell -c 'cmd'` from `ssh host cmd` / `scp`: passes through with `-c` intact and never wraps. Test in Task 1.
- `argv[0]` of `-foley-shell` with no args (macOS `login`): wraps when interactive; passes through as `-zsh` otherwise.
  Test in Task 1.
- `/etc/shells` with comments, blank lines and duplicates through symlinks (`/bin/bash` and `/usr/bin/bash` on merged
  /usr): parsed and de-duplicated. Test in Task 2.

---

### Task 1: `foley-shell` runtime

**Files:**
- Modify: `Cargo.toml` (add `[[bin]] name = "foley-shell" path = "src/shell/main.rs"`)
- Create: `src/shell/main.rs` (entry: flag dispatch, fact gathering, exec chain)
- Create: `src/shell/runtime.rs` (pure decisions, unit-tested)

**Interfaces (produced, in `runtime.rs`):**
- `fn config_path(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf>`
- `fn parse_config(text: &str) -> Option<PathBuf>` (first line trimmed, absolute only)
- `fn is_self(candidate: &Path, me: Option<&Path>) -> bool` (file name `foley-shell`, or canonical equal to `me`)
- `fn usable_shell(path: &Path, me: Option<&Path>) -> bool` (absolute, exists, executable file, not self)
- `const FALLBACKS: [&str; 3] = ["/bin/zsh", "/bin/bash", "/bin/sh"]`
- `fn resolve_shell(configured: Option<PathBuf>, me: Option<&Path>) -> Resolved` where
  `struct Resolved { shell: PathBuf, notice: Option<String> }` (the fallback line, `None` when the config was used)
- `struct Facts { args: Vec<OsString>, stdin_tty: bool, stdout_tty: bool, nested: bool, foley: Option<PathBuf>,
  alsa: bool }`
- `enum Plan { Wrap { foley: PathBuf }, PassThrough }`, `fn decide(f: &Facts) -> Plan`
- `fn login_args(args: &[OsString]) -> bool` (all of `-l`, `--login`, `-i`; empty counts)
- `fn shell_argv0(shell: &Path, login: bool) -> OsString` (`-zsh` or `zsh`)
- The fallback notice is printed by `main` when `login_args`, stdin and stderr are terminals.

- [ ] **Step 1: Write the failing tests** in `runtime.rs`:
  `config_path_prefers_xdg_and_ignores_empty`, `parse_config_trims_and_needs_absolute` (`"  /bin/zsh \r\n"` →
  `/bin/zsh`, `"zsh"` → None, `""` → None), `self_is_rejected_by_name_and_by_symlink` (tempdir symlink to `me`),
  `resolve_falls_back_when_config_missing_broken_or_self`, `decide_wraps_only_plain_login_in_terminal` (table: `[]`,
  `["-l"]`, `["--login","-i"]` wrap; `["-c","ls"]`, `["-l","-c","ls"]`, no tty, `nested`, no foley, no alsa →
  PassThrough), `argv0_uses_dash_for_login`.
- [ ] **Step 2:** `cargo test --bin foley-shell` → fails to compile.
- [ ] **Step 3: Implement** `runtime.rs` and `main.rs`. `main`: if `args[1]` is `--version` print
  `termfoley <CARGO_PKG_VERSION>`; `--help` print usage; `--setup` call `setup::run` (Task 2). Else gather facts
  (`IsTerminal`, `FOLEY` env non-empty, `find_foley` next to `current_exe` then `PATH`, `alsa_available()` via
  `dlopen("libasound.so.2", RTLD_LAZY|RTLD_NOLOAD)` then `RTLD_LAZY`, `dlclose`; always true off Linux), resolve the
  shell, print the fallback notice when there is one and the start is interactive, then exec with `CommandExt::exec`, `SHELL` set:
  Wrap → `foley <shell> -l` (on exec failure fall to pass-through); PassThrough → `<shell> <args>` with
  `arg0(shell_argv0)`. On failure try each `FALLBACKS` entry, then `/bin/sh`; if all fail print the error, exit 127.
- [ ] **Step 4:** `cargo test --bin foley-shell` passes; `cargo clippy --all-targets -- -D warnings` clean.
- [ ] **Step 5:** Manual: `target/debug/foley-shell -c 'echo $SHELL; echo $0'` prints the configured shell and its
  name; `--version` prints `termfoley 0.1.0`.

### Task 2: `foley-shell --setup`

**Files:**
- Create: `src/shell/setup.rs`

**Interfaces:**
- Consumes: `usable_shell`, `is_self`, `config_path`, `parse_config` from Task 1.
- Produces: `fn run(args: &[OsString]) -> i32` (called by `main` for `--setup …`), and pure helpers:
  - `struct SetupArgs { shell: Option<PathBuf>, no_login_shell: bool }`, `fn parse_setup_args(&[OsString]) ->
    Result<SetupArgs, String>`
  - `fn parse_etc_shells(text: &str) -> Vec<PathBuf>` (skip `#` comments and blanks, absolute only)
  - `fn shell_choices(listed: Vec<PathBuf>, me: Option<&Path>) -> Vec<PathBuf>` (usable, de-dup by canonical path,
    order kept)
  - `fn default_shell(configured, env_shell, account_shell, me, macos: bool) -> PathBuf`
  - `fn is_yes(answer: &str) -> bool`
  - `fn parse_choice(answer: &str, choices: &[PathBuf], default: &Path) -> Option<PathBuf>` (empty → default,
    number → that entry, absolute path → that path)
  - `fn write_config(path: &Path, shell: &Path) -> io::Result<()>` (create dir, temp file in same dir, rename)

- [ ] **Step 1: Write the failing tests:** `etc_shells_skips_comments_and_blanks`,
  `choices_drop_self_missing_and_duplicates` (tempdir with a symlink duplicate), `default_prefers_configured_then_env`
  (env `foley-shell` → account shell; both self → `/bin/zsh` on macOS, `/bin/bash` on Linux), `yes_is_only_y_or_yes`
  (`"Y"`, `" yes "` yes; `""`, `"n"`, `"yep"` no), `choice_accepts_enter_number_and_path`,
  `setup_args_parse_shell_and_no_login`, `write_config_is_atomic_and_round_trips` (via `parse_config`).
- [ ] **Step 2:** `cargo test --bin foley-shell` → fails.
- [ ] **Step 3: Implement.** Open `/dev/tty` read+write; on failure print `foley-shell: no terminal; run
  foley-shell --setup later` and return 0. Question 1 is skipped when `--shell` was given (still validated with
  `usable_shell`, exit 2 if not). Question 2: account shell via `getpwuid(getuid())`; if it canonically equals
  `current_exe()`, say so and skip; skip when `--no-login-shell`; on Linux without ALSA warn first. On yes: when the
  path isn't a line of `/etc/shells`, explain and run `sh -c 'printf "%s\n" "$1" | sudo tee -a /etc/shells
  >/dev/null' sh <path>`, then `chsh -s <path>`, each with stdin/stdout/stderr from `/dev/tty`; on failure print both
  commands. Print a summary.
- [ ] **Step 4:** tests pass; clippy clean.
- [ ] **Step 5:** Manual: `XDG_CONFIG_HOME=$tmp target/debug/foley-shell --setup --shell /bin/bash --no-login-shell`
  writes `$tmp/foley/shell` and never prompts.

### Task 3: `install.sh`

**Files:**
- Create: `install.sh` (repo root, mode 755)

- [ ] **Step 1:** Write the script per the spec's steps 1–7: `detect_target`, `resolve_tag` (curl `-sI` / wget
  `-S --spider` on `releases/latest`, take `Location` ending `/tag/<tag>`), `download`, `verify` (`sha256sum` or
  `shasum -a 256`, compare the first field), `install_bins` (temp file in target dir, `chmod 755`, `mv`), `path_hint`,
  `run_setup`, `main`. `FOLEY_ARCHIVE` skips tag and download and verifies `$FOLEY_ARCHIVE.sha256` if it exists.
- [ ] **Step 2:** `shellcheck -s sh install.sh` → clean.
- [ ] **Step 3:** Build release, package as the release workflow does, run
  `FOLEY_ARCHIVE=… FOLEY_INSTALL_DIR=$tmp/bin XDG_CONFIG_HOME=$tmp/cfg sh install.sh </dev/null` under both `sh` and
  `dash`: both binaries installed, version printed, no prompt. Re-run to check the upgrade path, and corrupt the
  `.sha256` to check it stops.

### Task 4: Release and CI

**Files:**
- Modify: `.github/workflows/release.yml` (copy `foley-shell` into the archive, smoke-test it, attach `install.sh`)
- Modify: `.github/workflows/ci.yml` (`shellcheck` job; `install` job on ubuntu-latest and macos-latest that builds
  release, packages, runs the installer with `</dev/null` under `timeout`, checks both binaries, and checks with
  `ldd`/`otool -L` that `foley-shell` has no `libasound`/`CoreAudio`/`AudioToolbox`)

- [ ] **Step 1:** Edit both workflows; package step shared in shape (same directory name and `shasum` line).
- [ ] **Step 2:** Locally run the same `otool -L target/release/foley-shell` check; expect no audio frameworks.

### Task 5: Docs

**Files:**
- Modify: `README.md` (Install: one-liner first, then manual download and `cargo install`; new "Always on:
  foley-shell" section with the manual undo)
- Modify: `CHANGELOG.md` (Unreleased entry)

- [ ] **Step 1:** Write both. **Step 2:** final `cargo fmt --check`, clippy, `cargo test`, shellcheck; commit.
