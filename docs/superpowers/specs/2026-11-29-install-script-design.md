# One-line installer and `foley-shell`: design

Status: approved by the author. Date: 2026-11-29.

## Why

Today termfoley installs with `cargo install --git …` (needs a Rust toolchain) or by downloading a release archive by
hand and moving the binary. The goal is a single command that anyone on macOS or Linux can paste:

```sh
curl -fsSL https://raw.githubusercontent.com/pyldin601/termfoley/master/install.sh | sh
```

It picks the right release archive for the machine, verifies it, installs it, and optionally sets up a shell that
always runs inside `foley`, which is how the author uses it day to day (today through a hand-made
`~/.local/bin/termtick-zsh` login-shell wrapper).

## What gets built

Three pieces:

1. **`foley-shell`**, a new, second binary in the crate. It is meant to be used as a login shell: it runs a chosen
   underlying shell (zsh, bash, fish, …) inside `foley` in interactive terminals, and is a transparent pass-through
   everywhere else. It also has a `--setup` mode with the interactive questions.
2. **`install.sh`**, a small POSIX shell script at the repo root: detect the platform, download and verify the archive,
   install `foley` and `foley-shell`, then hand over to `foley-shell --setup`.
3. **Release and CI changes** so archives carry both binaries and the installer is tested.

`foley` itself does not change.

## Goals

- One command installs the right binaries for macOS or Linux on x86_64 or arm64, without Rust, without sudo.
- Optional, guided setup of `foley-shell`: pick the shell it wraps, optionally make it the login shell.
- Re-running the one-liner upgrades in place, keeping the user's setup.
- A user can read the downloaded script before piping it to `sh`: it stays short and does nothing surprising.

## Non-goals

- Windows, musl/Alpine, glibc older than 2.35 (no binaries exist for them; the installer says so and stops).
- Homebrew formula, apt/rpm packages, cargo-dist. (Possible later; not part of this work.)
- An uninstall command. The README documents the manual undo (see "README").
- Passing `foley` options (volume, sounds) through `foley-shell`. A config file for `foley` is already on the roadmap
  and is separate work.
- Migrating the author's own `~/.local/bin/termtick-zsh`; the author can switch by running the installer.

## Anti-goals (failure even if it "works")

- **Leaving the user without a working login shell.** `foley-shell` must start a usable shell in every case: missing
  config, broken config, missing or broken `foley`, no terminal, being run by `scp`/`ssh host cmd`/scripts.
- **Sudo or a password prompt the user didn't say yes to.**
- **Editing the user's dotfiles.** The installer never writes to `~/.zshrc`, `~/.bashrc`, fish config, etc.
- **Running a half-downloaded script.** `install.sh` puts all work in functions and calls `main` on its last line.
- **Hanging in CI or other non-interactive use** waiting for an answer.

## Approaches considered

- **A. One hand-written `install.sh` does everything** (download, questions, `/etc/shells`, `chsh`). All in one
  place, but the riskiest logic (prompts, sudo, changing the login shell) lives in shell, which is the hardest to test,
  and changing the wrapped shell later means re-running the curl command.
- **B. cargo-dist.** Generates the installer and release workflow, Homebrew almost for free. But its installer can't
  ask our questions or do the login-shell step, so a second setup step is needed anyway, and it would replace the
  existing release workflow.
- **C. Thin download script + `foley-shell --setup` in Rust.** *Chosen.* The part people must trust (the piped script)
  stays about 60 lines; the part that can break a login shell is Rust with unit tests; `foley-shell --setup` can be
  re-run any time to change shells.

## Decisions (made with the author)

- Install directory: `~/.local/bin` by default, overridable with `FOLEY_INSTALL_DIR`. No sudo for the install.
- The installer offers to make `foley-shell` the login shell; **the default answer is no**. On yes it adds it to
  `/etc/shells` with sudo (the user types their password) and runs `chsh`.
- Shape of the solution: approach C.
- `foley` and `foley-shell` are two separate commands: `foley <command>` wraps any program; `foley-shell` wraps the
  shell the user chose.

## Design

### `foley-shell` (runtime)

A second `[[bin]]` in the crate, `src/bin/foley-shell.rs` (or `src/shell/…` plus a thin bin file; builder's call). It
uses only `std` and `libc`; it must not pull in audio or pty code. It does not link `foley`'s code: it `exec`s the
`foley` binary.

On start it decides between **wrap** and **pass through**, then `exec`s. It never spawns and waits; after the `exec` it
is gone.

1. **Resolve the underlying shell** (never fails):
   - Read `$XDG_CONFIG_HOME/foley/shell`, falling back to `~/.config/foley/shell` when `XDG_CONFIG_HOME` is unset or
     empty. The file holds one line: an absolute path to a shell. Surrounding whitespace is ignored.
   - Accept it only if it is absolute, exists, is executable, and is not `foley-shell` itself (compare canonical paths
     against `std::env::current_exe()`, and also reject any path whose file name is `foley-shell`).
   - Otherwise fall back to the first existing of `/bin/zsh` (macOS), `/bin/bash`, `/bin/sh`. On fallback, print one
     line to stderr only when stderr is a terminal and the shell is interactive (see below), for example
     `foley-shell: no shell configured, using /bin/zsh (run foley-shell --setup)`.
2. **Wrap** when all of these hold:
   - every argument is one of `-l`, `--login`, `-i` (so a plain login, or a terminal app that passes `-l`);
   - stdin and stdout are terminals;
   - `FOLEY` is unset or empty (not already inside `foley`);
   - a `foley` executable is found: first next to `current_exe()` (same directory), then on `PATH`;
   - on Linux only: `libasound.so.2` can be loaded (`libc::dlopen("libasound.so.2", RTLD_LAZY | RTLD_NOLOAD)` first,
     then a plain `RTLD_LAZY` `dlopen`, closing the handle after). See "ALSA on Linux" below.
   Wrap means: `exec foley <shell> -l`, keeping the environment, with `SHELL` set to the underlying shell's path.
   (`-l` is understood by zsh, bash and fish. `foley` already keeps the working directory and sets `FOLEY=1` for the
   child, and already runs silently if the audio device can't be opened; a missing ALSA library is a different case,
   covered below.)
3. **Pass through** otherwise: `exec <shell> <same args>`, with `SHELL` set to the underlying shell. If our `argv[0]`
   starts with `-` (the login convention used by `login`, terminal apps, sshd), pass `argv[0]` as `-<shell file name>`
   (for example `-zsh`) so the underlying shell knows it is a login shell; otherwise pass the shell's file name.
4. If `exec` itself fails, try the fallback chain from step 1, and finally `/bin/sh`. Only if every `exec` fails print
   the error and exit 127.

Why `SHELL` is set to the underlying shell: once `foley-shell` is the login shell, `$SHELL` would otherwise point at
`foley-shell`, and tools that look at `$SHELL`'s name to decide on syntax (completion installers, `conda init`,
rustup's PATH notes, editors' `:sh`) would be confused. Tools that spawn `$SHELL` get the real shell, which is right:
the outer `foley` already sounds them.

### ALSA on Linux (my call, after review)

`foley` is dynamically linked against ALSA (`alsa-sys` links `libasound` through pkg-config, not statically). On a
Linux machine without `libasound.so.2`, the dynamic loader kills `foley` before `main`, with exit 127. Its existing
"running silently" fallback only covers a missing audio device, not a missing library. Because `foley-shell` `exec`s
`foley` and is gone afterwards, a wrap there would end every interactive login at once. Headless servers and minimal
containers with a new enough glibc are where that happens.

Handling, which keeps `foley` unchanged and `foley-shell` exec-only:

- `foley-shell` checks that the library can be loaded before wrapping (see the wrap conditions) and passes through if it
  can't. The check is one `dlopen`, which is cheap.
- `install.sh` warns and continues when the library is missing (as in its step 1), and its final `foley --version` must
  not abort the install under `set -e`: on failure it prints that `foley` needs ALSA (`libasound2` on Debian and
  Ubuntu, `alsa-lib` on Fedora).
- `foley-shell --setup` warns before the login-shell question when the library is missing: `foley-shell` will act like
  the plain shell until ALSA is installed. The question still defaults to no.
- Making `foley` load ALSA at runtime, so it can run silently without the library, is a possible later change to
  `foley` and is not part of this work.

`foley-shell --version` prints `termfoley <version>`, `--help` prints usage. These two flags and `--setup` are only
recognized as the first argument, so they can't collide with shell arguments like `-c`.

### `foley-shell --setup` (interactive)

Run by the installer, and by users any time later. All questions are read from and written to the terminal directly
(`/dev/tty`), not stdin/stdout, so it works when the installer itself is piped into `sh`. If `/dev/tty` can't be opened,
print how to run setup later and exit 0.

Flow:

1. **Which shell to wrap.** List the shells in `/etc/shells` that exist and aren't `foley-shell`, de-duplicated by
   canonical path, numbered. Default: the currently configured shell if there is one; otherwise `$SHELL`, unless that is
   `foley-shell`, in which case the user's account shell from the password database if it isn't `foley-shell`, else
   `/bin/zsh` on macOS and `/bin/bash` on Linux. Enter keeps the default. Also accept a typed absolute path.
   Write the choice to the config file (create the directory; write to a temp file in the same directory and rename).
2. **Login shell.** If `foley-shell` already is the login shell (account shell from the password database, via
   `getpwuid`, canonically equal to this binary), say so and skip. Otherwise ask
   `Make foley-shell your login shell? [y/N]`. Only `y`/`yes` (any case) is yes.
   - On yes: if the path isn't already a line in `/etc/shells`, append it with `sudo` (for example
     `printf '%s\n' <path> | sudo tee -a /etc/shells >/dev/null`), telling the user first that sudo will ask for their
     password and why. Then run `chsh -s <path>` (macOS asks for the password itself). Both `sudo` and `chsh` get the
     terminal (`/dev/tty`) as stdin, stdout and stderr, because the installer's own stdin is the curl pipe. Report success, or the failure
     and the two commands to run by hand.
   - The path registered is the installed `foley-shell` path (`current_exe()`, canonicalized).
3. Print a short summary: which shell is wrapped, whether it is the login shell, and that new terminals will use it.

Non-interactive flags (my call, for scripted installs and tests): `--setup --shell <path>` sets the shell without the
first question; `--setup --no-login-shell` skips the second question. Setup never changes the login shell without an
interactive yes.

### `install.sh` (download and install)

POSIX `sh` (must run under dash and macOS `/bin/sh`); `set -eu`; everything inside functions; `main "$@"` on the last
line. Target size around 60–100 lines. Uses only `uname`, `curl` or `wget`, `tar`, `mktemp`, `shasum -a 256` or
`sha256sum`, and standard utilities. No `jq`.

1. **Platform → target.**
   - `uname -s`: `Darwin` → `apple-darwin`, `Linux` → `unknown-linux-gnu`, anything else → error.
   - `uname -m`: `x86_64`/`amd64` → `x86_64`, `arm64`/`aarch64` → `aarch64`, else error.
   - macOS under Rosetta (`sysctl -n sysctl.proc_translated` prints `1`) → `aarch64`.
   - Linux: refuse musl (for example `ldd --version 2>&1` mentions musl, or `/lib/ld-musl-*` exists) and glibc older
     than 2.35 (`getconf GNU_LIBC_VERSION`), with a message that points to `cargo install`. Warn, but continue, if
     `libasound.so.2` isn't found (`ldconfig -p`), saying sound needs ALSA.
2. **Version.** `FOLEY_VERSION` (for example `v0.2.0`) pins a version; otherwise resolve the latest release tag from the
   redirect of `https://github.com/pyldin601/termfoley/releases/latest` (the `Location` header ends in `/tag/<tag>`).
   No GitHub API, to avoid rate limits. If no release exists, say so clearly.
3. **Download** `termfoley-<tag>-<target>.tar.gz` and its `.sha256` from
   `https://github.com/pyldin601/termfoley/releases/download/<tag>/` into a `mktemp -d` directory removed by a `trap`
   on exit. Verify the checksum; stop on mismatch.
4. **Install** `foley` and `foley-shell` into `FOLEY_INSTALL_DIR` (default `$HOME/.local/bin`, created if missing).
   Each binary is copied to a temp file in that same directory, `chmod 755`, then `mv`d over the old one, so a running
   `foley-shell` (the user's login shell) keeps working during an upgrade.
5. **PATH.** If the install directory isn't on `PATH`, print the exact line to add for the user's shell (from
   `$SHELL`'s name: zsh → `~/.zshrc`, bash → `~/.bashrc` (and `~/.bash_profile` on macOS), fish →
   `fish_add_path ~/.local/bin`), and do not edit anything.
6. **Setup.** Run `"$dir/foley-shell" --setup` unless one of these holds, in which case print a one-line hint instead:
   - `FOLEY_NO_SETUP=1` is set;
   - `/dev/tty` can't actually be opened (test by opening it, for example `( : </dev/tty ) 2>/dev/null`, not with
     `-r`, which passes on CI runners that have no controlling terminal);
   - a `foley-shell` config already exists (an upgrade). The hint is then
     `Kept your foley-shell setup; run foley-shell --setup to change it.` (My call: upgrades don't ask again.)

   Otherwise the hint is `Run foley-shell --setup to make a shell that always runs inside foley.` Setup failing doesn't
   fail the install.
7. Print what was installed and where, and the installed version (`foley --version`).

For tests (my call): `FOLEY_ARCHIVE=/path/to/termfoley-…tar.gz` installs from a local archive (skipping version
resolution and download, still verifying a sibling `.sha256` if present).

### Release workflow

- Package `foley-shell` next to `foley` in each archive (`termfoley-<tag>-<target>/foley`, `…/foley-shell`).
- Smoke-test `foley-shell --version` alongside `foley --version` (not on the cross-built Intel macOS target).
- Optionally attach `install.sh` to each release, so `releases/download/<tag>/install.sh` is a versioned copy. The
  documented one-liner still uses the `master` raw URL. Builder's call.

### CI

- `shellcheck install.sh` (POSIX mode).
- An install test on `ubuntu-latest` and `macos-latest`: build release binaries, package them the way the release
  workflow does, run `FOLEY_ARCHIVE=… FOLEY_INSTALL_DIR=$RUNNER_TEMP/bin sh install.sh </dev/null`, then check both
  binaries run and that it didn't hang or prompt.
- A check that `foley-shell` doesn't link the audio stack: `ldd` on Linux (no `libasound`), `otool -L` on macOS (no
  CoreAudio or AudioToolbox).
- Unit tests for `foley-shell`: the wrap/pass-through decision (as a pure function of args, terminal flags, env and
  "foley found"), shell resolution and its fallbacks (including a config that points at `foley-shell`), `argv[0]`
  login naming, `/etc/shells` parsing and de-duplication, and the default-shell choice in setup.

### README

- Install section: lead with the one-liner, then manual download and `cargo install` as alternatives.
- A short "Always on: foley-shell" section: what it does, `foley-shell --setup`, and the manual undo:
  `chsh -s /bin/zsh` (or the previous shell), remove the line from `/etc/shells`, delete
  `~/.local/bin/foley ~/.local/bin/foley-shell ~/.config/foley`.
- CHANGELOG entry under Unreleased.

## Constraints

- Rust 2024, MSRV 1.88, `rustfmt.toml` (2-space indent, 120 columns), clippy clean with `-D warnings`.
- `install.sh` follows the repo's 2-space indent; it must pass `shellcheck`.
- The one-liner only works once a release with the new archives exists. There is currently no release (v0.1.0 was
  deleted after the rename); cutting the first termfoley release is a separate step for the author.

## Left to the builder

- Module layout for `foley-shell` and how the decision logic is split for testing.
- Exact prompt wording and output formatting, within the flows above.
- Whether `install.sh` is also attached to releases.
- How the CI install test packages the archive (reuse a script, or inline steps).
