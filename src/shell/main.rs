//! foley-shell: a login shell that runs your chosen shell inside foley in interactive terminals, and runs it directly
//! everywhere else (scripts, `scp`, `ssh host command`). It never waits for the shell: it `exec`s, and is gone.

mod runtime;
mod setup;

use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use runtime::{Facts, Plan};

const USAGE: &str = "\
usage: foley-shell [shell arguments...]
       foley-shell --setup [--shell <path>] [--no-login-shell]
       foley-shell --version | --help

Runs your chosen shell inside foley in interactive terminals, and runs it
directly everywhere else (scripts, scp, ssh host command). Use it as your login
shell, or as the command of your terminal app.

The shell to run is read from ~/.config/foley/shell ($XDG_CONFIG_HOME/foley/shell).

Options (only as the first argument):
  --setup            choose the shell and, if you like, make foley-shell your
                     login shell; asks on the terminal
    --shell <path>     use this shell instead of asking
    --no-login-shell   don't offer to change the login shell
  --version          show the version
  --help             show this help";

fn main() {
  let mut args = std::env::args_os();
  let argv0 = args.next().unwrap_or_default();
  let args: Vec<OsString> = args.collect();

  match args.first().and_then(|arg| arg.to_str()) {
    Some("--version") => {
      println!("termfoley {}", env!("CARGO_PKG_VERSION"));
      return;
    }
    Some("--help") => {
      println!("{USAGE}");
      return;
    }
    Some("--setup") => std::process::exit(setup::run(&args[1..])),
    _ => {}
  }

  let me = current_exe();
  let configured = runtime::config_path(
    std::env::var_os("XDG_CONFIG_HOME").as_deref(),
    std::env::var_os("HOME").as_deref(),
  )
  .and_then(|path| std::fs::read(path).ok())
  .and_then(|text| runtime::parse_config(&text));
  let resolved = runtime::resolve_shell(configured, me.as_deref());

  let stdin_tty = io::stdin().is_terminal();
  let stdout_tty = io::stdout().is_terminal();
  let nested = std::env::var_os("FOLEY").is_some_and(|value| !value.is_empty());
  // Looking for foley and loading ALSA only matter for an interactive start; skip them for scp and scripts.
  let candidate = runtime::login_args(&args) && stdin_tty && stdout_tty && !nested;
  let foley = if candidate { find_foley(me.as_deref()) } else { None };
  let alsa = foley.is_some() && runtime::alsa_available();
  let facts = Facts {
    args,
    stdin_tty,
    stdout_tty,
    nested,
    foley,
    alsa,
  };

  if let Some(notice) = &resolved.notice
    && runtime::login_args(&facts.args)
    && stdin_tty
    && io::stderr().is_terminal()
  {
    eprintln!("{notice}");
  }

  if let Plan::Wrap(foley) = runtime::decide(&facts) {
    // On success this doesn't return. If it fails, run the shell directly instead.
    let _ = Command::new(foley)
      .arg(&resolved.shell)
      .arg("-l")
      .env("SHELL", &resolved.shell)
      .exec();
  }

  let login = runtime::is_login_argv0(&argv0);
  let mut tried: Vec<PathBuf> = Vec::new();
  let mut last_error = None;
  let chain = std::iter::once(resolved.shell).chain(runtime::FALLBACKS.iter().map(PathBuf::from));
  for shell in chain {
    if tried.contains(&shell) {
      continue;
    }
    let error = Command::new(&shell)
      .arg0(runtime::shell_argv0(&shell, login))
      .args(&facts.args)
      .env("SHELL", &shell)
      .exec();
    last_error = Some(format!("{}: {error}", shell.display()));
    tried.push(shell);
  }
  eprintln!("foley-shell: can't start a shell ({})", last_error.unwrap_or_default());
  std::process::exit(127);
}

/// This binary's canonical path, if it can be found.
fn current_exe() -> Option<PathBuf> {
  std::env::current_exe().ok()?.canonicalize().ok()
}

/// foley next to this binary (they are installed together), else the first one on `PATH`.
fn find_foley(me: Option<&Path>) -> Option<PathBuf> {
  let beside = me.and_then(Path::parent).map(Path::to_path_buf);
  let path = std::env::var_os("PATH").unwrap_or_default();
  runtime::find_program("foley", beside.into_iter().chain(std::env::split_paths(&path)))
}
