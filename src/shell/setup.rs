//! `foley-shell --setup`: choose the shell to wrap and, on an explicit yes, make foley-shell the login shell.
//!
//! Questions go to and answers come from `/dev/tty`, not stdin and stdout, so setup works when the installer that
//! runs it was itself piped into `sh`.

use std::ffi::{CStr, OsStr, OsString};
use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::runtime::{self, usable_shell};

const ETC_SHELLS: &str = "/etc/shells";

/// The termfoley logo, the same as at the top of the README.
const LOGO: &str = r"  __                        _____      .__
_/  |_  ___________  ______/ ____\____ |  |   ____ ___.__.
\   __\/ __ \_  __ \/     \   __\/  _ \|  | _/ __ <   |  |
 |  | \  ___/|  | \/  Y Y  \  | (  <_> )  |_\  ___/\___  |
 |__|  \___  >__|  |__|_|  /__|  \____/|____/\___  > ____|
           \/            \/                      \/\/
";

#[derive(Debug, Default, PartialEq)]
pub struct SetupArgs {
  pub shell: Option<PathBuf>,
  pub no_login_shell: bool,
}

pub fn parse_setup_args(args: &[OsString]) -> Result<SetupArgs, String> {
  let mut parsed = SetupArgs::default();
  let mut args = args.iter();
  while let Some(arg) = args.next() {
    match arg.to_str() {
      Some("--shell") => {
        let shell = args.next().ok_or("--shell needs a path")?;
        parsed.shell = Some(PathBuf::from(shell));
      }
      Some("--no-login-shell") => parsed.no_login_shell = true,
      _ => return Err(format!("unknown --setup option `{}`", arg.to_string_lossy())),
    }
  }
  Ok(parsed)
}

/// The shells listed in `/etc/shells`: absolute paths, without comments and blank lines.
pub fn parse_etc_shells(text: &[u8]) -> Vec<PathBuf> {
  text
    .split(|&b| b == b'\n')
    .map(|line| line.split(|&b| b == b'#').next().unwrap_or_default().trim_ascii())
    .map(|line| PathBuf::from(std::ffi::OsStr::from_bytes(line)))
    .filter(|path| path.is_absolute())
    .collect()
}

/// The shells to offer: the listed ones that can be used, without foley-shell, and without duplicates of the same
/// file (such as `/bin/bash` and `/usr/bin/bash` on a merged /usr). Order is kept; the first name of a file wins.
pub fn shell_choices(listed: Vec<PathBuf>, me: Option<&Path>) -> Vec<PathBuf> {
  let mut seen = Vec::new();
  let mut choices = Vec::new();
  for shell in listed {
    if !usable_shell(&shell, me) {
      continue;
    }
    let real = shell.canonicalize().unwrap_or_else(|_| shell.clone());
    if !seen.contains(&real) {
      seen.push(real);
      choices.push(shell);
    }
  }
  choices
}

/// The shell in use now: the configured shell, else `$SHELL`, else the account's shell, skipping any that is
/// foley-shell or can't be used.
pub fn current_shell(
  configured: Option<&Path>,
  env_shell: Option<&Path>,
  account_shell: Option<&Path>,
  me: Option<&Path>,
) -> Option<PathBuf> {
  [configured, env_shell, account_shell]
    .into_iter()
    .flatten()
    .find(|shell| usable_shell(shell, me))
    .map(Path::to_path_buf)
}

/// The answer Enter gives to "which shell": the current shell (see [`current_shell`]), else the platform's usual
/// shell.
pub fn default_shell(
  configured: Option<&Path>,
  env_shell: Option<&Path>,
  account_shell: Option<&Path>,
  me: Option<&Path>,
  macos: bool,
) -> PathBuf {
  current_shell(configured, env_shell, account_shell, me)
    .unwrap_or_else(|| PathBuf::from(if macos { "/bin/zsh" } else { "/bin/bash" }))
}

/// ANSI colors for setup's output, or none at all.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
  color: bool,
}

impl Style {
  pub const PLAIN: Style = Style { color: false };

  /// Colors for a terminal, unless `NO_COLOR` is set to anything (https://no-color.org) or `TERM` is `dumb`.
  pub fn for_terminal(no_color: Option<&OsStr>, term: Option<&OsStr>) -> Style {
    let no_color = no_color.is_some_and(|value| !value.is_empty());
    let dumb = term.is_some_and(|term| term == "dumb");
    Style {
      color: !no_color && !dumb,
    }
  }

  fn paint(self, code: &str, text: impl Display) -> String {
    if self.color {
      format!("\x1b[{code}m{text}\x1b[0m")
    } else {
      text.to_string()
    }
  }

  pub fn bold(self, text: impl Display) -> String {
    self.paint("1", text)
  }

  pub fn dim(self, text: impl Display) -> String {
    self.paint("2", text)
  }

  pub fn green(self, text: impl Display) -> String {
    self.paint("32", text)
  }

  pub fn yellow(self, text: impl Display) -> String {
    self.paint("33", text)
  }

  pub fn cyan(self, text: impl Display) -> String {
    self.paint("36", text)
  }
}

/// One numbered line of the shell list, marked `(current)` when it is the same file as the current shell.
pub fn choice_line(number: usize, shell: &Path, current: Option<&Path>, style: Style) -> String {
  let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
  let mark = if current.is_some_and(|current| real(current) == real(shell)) {
    format!(" {}", style.green("(current)"))
  } else {
    String::new()
  };
  format!(
    "  {} {}{mark}",
    style.dim(format!("{number})")),
    style.cyan(shell.display())
  )
}

/// A question and its default or choices, such as `Make foley-shell your login shell? [y/N] `.
fn question(style: Style, text: &str, hint: &str) -> String {
  format!("{} {} ", style.bold(text), style.dim(hint))
}

/// Only `y` and `yes`, in any case, are a yes; everything else, including Enter, is no.
pub fn is_yes(answer: &str) -> bool {
  let answer = answer.trim();
  answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

/// The shell an answer to "which shell" picks: Enter keeps `default`, a number picks from `choices`, and an absolute
/// path is taken as typed. `None` for anything else.
pub fn parse_choice(answer: &str, choices: &[PathBuf], default: &Path) -> Option<PathBuf> {
  let answer = answer.trim();
  if answer.is_empty() {
    return Some(default.to_path_buf());
  }
  if let Ok(n) = answer.parse::<usize>() {
    return n.checked_sub(1).and_then(|i| choices.get(i)).cloned();
  }
  let path = PathBuf::from(answer);
  path.is_absolute().then_some(path)
}

/// Writes the config file atomically: a temp file in the same directory, renamed over the old one.
pub fn write_config(path: &Path, shell: &Path) -> io::Result<()> {
  let dir = path
    .parent()
    .ok_or_else(|| io::Error::other("config path has no directory"))?;
  fs::create_dir_all(dir)?;
  let tmp = dir.join(format!(".shell.{}.tmp", std::process::id()));
  let write = || -> io::Result<()> {
    let mut file = File::create(&tmp)?;
    file.write_all(shell.as_os_str().as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::rename(&tmp, path)
  };
  write().inspect_err(|_| {
    let _ = fs::remove_file(&tmp);
  })
}

/// Quotes `path` for a shell command the user copies, when it needs it.
fn sh_quote(path: &Path) -> String {
  let text = path.to_string_lossy();
  let safe = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
  if text.chars().all(safe) {
    text.into_owned()
  } else {
    format!("'{}'", text.replace('\'', r"'\''"))
  }
}

/// The login shell of the current user, from the password database.
fn account_shell() -> Option<PathBuf> {
  // SAFETY: getpwuid returns null or a pointer to static storage, read before any other passwd call; this program
  // is single-threaded.
  unsafe {
    let pw = libc::getpwuid(libc::getuid());
    if pw.is_null() || (*pw).pw_shell.is_null() {
      return None;
    }
    let shell = CStr::from_ptr((*pw).pw_shell).to_bytes();
    (!shell.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(shell)))
  }
}

/// The terminal, for questions and answers.
struct Tty {
  reader: BufReader<File>,
  writer: File,
  style: Style,
}

impl Tty {
  fn open() -> io::Result<Self> {
    let file = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
    Ok(Tty {
      writer: file.try_clone()?,
      reader: BufReader::new(file),
      style: Style::for_terminal(
        std::env::var_os("NO_COLOR").as_deref(),
        std::env::var_os("TERM").as_deref(),
      ),
    })
  }

  fn say(&mut self, text: &str) {
    let _ = writeln!(self.writer, "{text}");
  }

  /// Prints `prompt` and reads a line; end of input reads as an empty answer.
  fn ask(&mut self, prompt: &str) -> String {
    let _ = write!(self.writer, "{prompt}");
    let _ = self.writer.flush();
    let mut line = String::new();
    if self.reader.read_line(&mut line).unwrap_or(0) == 0 {
      let _ = writeln!(self.writer);
    }
    line
  }

  /// The terminal as a child's stdin, stdout or stderr.
  fn stdio(&self) -> Stdio {
    self
      .writer
      .try_clone()
      .map(Stdio::from)
      .unwrap_or_else(|_| Stdio::inherit())
  }
}

/// Prints to the terminal, or to stdout when there is none.
fn say(tty: &mut Option<Tty>, text: &str) {
  match tty {
    Some(tty) => tty.say(text),
    None => println!("{text}"),
  }
}

/// Runs setup and returns the exit code.
pub fn run(args: &[OsString]) -> i32 {
  let opts = match parse_setup_args(args) {
    Ok(opts) => opts,
    Err(message) => {
      eprintln!("foley-shell: {message}\n\nRun foley-shell --help for usage.");
      return 2;
    }
  };
  let me = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
  let Some(config) = runtime::config_path(
    std::env::var_os("XDG_CONFIG_HOME").as_deref(),
    std::env::var_os("HOME").as_deref(),
  ) else {
    eprintln!("foley-shell: HOME isn't set, so there is nowhere to keep the setup");
    return 1;
  };
  let mut tty = Tty::open().ok();
  // Without a terminal, output goes to stdout, which is no terminal either: keep it plain.
  let style = tty.as_ref().map_or(Style::PLAIN, |tty| tty.style);
  if let Some(tty) = tty.as_mut() {
    for line in LOGO.lines() {
      tty.say(&style.cyan(line));
    }
    tty.say("");
  }

  let shell = match (opts.shell, tty.as_mut()) {
    (Some(shell), _) => {
      if !usable_shell(&shell, me.as_deref()) {
        eprintln!("foley-shell: {} isn't a shell that can be used here", shell.display());
        return 2;
      }
      shell
    }
    (None, Some(tty)) => ask_shell(tty, &config, me.as_deref()),
    (None, None) => {
      eprintln!("foley-shell: no terminal to ask on; run foley-shell --setup later");
      return 0;
    }
  };
  if let Err(err) = write_config(&config, &shell) {
    eprintln!("foley-shell: can't write {}: {err}", config.display());
    return 1;
  }

  say(
    &mut tty,
    &format!(
      "{} {} {}",
      style.green("foley-shell will run"),
      style.cyan(shell.display()),
      style.green("inside foley.")
    ),
  );

  let me_path = me.clone().unwrap_or_else(|| PathBuf::from(runtime::SELF_NAME));
  let already = me.is_some() && account_shell().and_then(|s| s.canonicalize().ok()) == me;
  let login = if already {
    say(&mut tty, &style.green("foley-shell is already your login shell."));
    true
  } else if opts.no_login_shell {
    false
  } else if let Some(tty) = tty.as_mut() {
    ask_login_shell(tty, &me_path, &shell)
  } else {
    false
  };

  say(&mut tty, "");
  if login {
    say(&mut tty, &style.bold("New terminals will run your shell inside foley."));
  } else {
    say(
      &mut tty,
      "Your login shell is unchanged. To use foley-shell, set your terminal app's command to",
    );
    say(&mut tty, &format!("  {}", style.cyan(me_path.display())));
    say(
      &mut tty,
      &format!("or run {} again.", style.cyan("foley-shell --setup")),
    );
  }
  0
}

fn ask_shell(tty: &mut Tty, config: &Path, me: Option<&Path>) -> PathBuf {
  let configured = fs::read(config).ok().and_then(|text| runtime::parse_config(&text));
  let env_shell = std::env::var_os("SHELL").map(PathBuf::from);
  let account = account_shell();
  let current = current_shell(configured.as_deref(), env_shell.as_deref(), account.as_deref(), me);
  let default = default_shell(
    configured.as_deref(),
    env_shell.as_deref(),
    account.as_deref(),
    me,
    cfg!(target_os = "macos"),
  );
  let listed = fs::read(ETC_SHELLS)
    .map(|text| parse_etc_shells(&text))
    .unwrap_or_default();
  let choices = shell_choices(listed, me);

  let style = tty.style;
  tty.say(&style.bold("Which shell should foley-shell run inside foley?"));
  for (i, shell) in choices.iter().enumerate() {
    tty.say(&choice_line(i + 1, shell, current.as_deref(), style));
  }
  loop {
    let answer = tty.ask(&question(style, "Number or path", &format!("[{}]:", default.display())));
    match parse_choice(&answer, &choices, &default) {
      Some(shell) if usable_shell(&shell, me) => return shell,
      Some(shell) => tty.say(&style.yellow(format!("{} isn't a shell that can be used here.", shell.display()))),
      None => tty.say(&style.yellow("Type a number from the list, a full path, or press Enter.")),
    }
  }
}

/// Says that the login shell wasn't changed, why, and the commands that change it by hand.
fn say_manual(tty: &mut Tty, problem: &str, me: &Path) {
  let style = tty.style;
  let me = sh_quote(me);
  tty.say(&format!("{} To do it by hand:", style.yellow(problem)));
  tty.say(&format!(
    "  {}",
    style.cyan(format!("printf '%s\\n' {me} | sudo tee -a /etc/shells"))
  ));
  tty.say(&format!("  {}", style.cyan(format!("chsh -s {me}"))));
}

/// Asks whether to make foley-shell the login shell and, on yes, does it. Returns whether it is now the login shell.
fn ask_login_shell(tty: &mut Tty, me: &Path, shell: &Path) -> bool {
  let style = tty.style;
  if !runtime::alsa_available() {
    tty.say(&format!(
      "{} foley needs ALSA (libasound.so.2), which isn't installed. Until it is, foley-shell acts like plain {}.",
      style.yellow("Note:"),
      shell.display()
    ));
  }
  if !is_yes(&tty.ask(&question(style, "Make foley-shell your login shell?", "[y/N]"))) {
    return false;
  }

  let listed = fs::read(ETC_SHELLS)
    .map(|text| parse_etc_shells(&text))
    .unwrap_or_default();
  if !listed.iter().any(|listed| listed == me) {
    tty.say(&style.dim(format!(
      "chsh only accepts shells listed in /etc/shells, so {} will be added there with sudo, which may ask for your password.",
      me.display()
    )));
    let added = Command::new("sh")
      .args(["-c", r#"printf '%s\n' "$1" | sudo tee -a /etc/shells >/dev/null"#, "sh"])
      .arg(me)
      .stdin(tty.stdio())
      .stdout(tty.stdio())
      .stderr(tty.stdio())
      .status()
      .is_ok_and(|status| status.success());
    if !added {
      say_manual(tty, "Couldn't add it to /etc/shells.", me);
      return false;
    }
  }
  let changed = Command::new("chsh")
    .arg("-s")
    .arg(me)
    .stdin(tty.stdio())
    .stdout(tty.stdio())
    .stderr(tty.stdio())
    .status()
    .is_ok_and(|status| status.success());
  if changed {
    tty.say(&style.green("foley-shell is now your login shell."));
  } else {
    say_manual(tty, "chsh didn't change the login shell.", me);
  }
  changed
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::runtime::testutil::{make_exe, temp_dir};
  use std::os::unix::fs::symlink;

  #[test]
  fn setup_args_parse_shell_and_no_login() {
    let os = |args: &[&str]| args.iter().map(OsString::from).collect::<Vec<_>>();
    assert_eq!(parse_setup_args(&[]), Ok(SetupArgs::default()));
    assert_eq!(
      parse_setup_args(&os(&["--shell", "/bin/bash", "--no-login-shell"])),
      Ok(SetupArgs {
        shell: Some(PathBuf::from("/bin/bash")),
        no_login_shell: true
      })
    );
    assert!(parse_setup_args(&os(&["--shell"])).is_err());
    assert!(parse_setup_args(&os(&["--yes"])).is_err());
  }

  #[test]
  fn etc_shells_skips_comments_and_blanks() {
    let text = b"# List of acceptable shells\n\n/bin/bash\n  /bin/zsh  # comment\nrelative\n/usr/bin/fish";
    assert_eq!(
      parse_etc_shells(text),
      ["/bin/bash", "/bin/zsh", "/usr/bin/fish"].map(PathBuf::from)
    );
  }

  #[test]
  fn choices_drop_self_missing_and_duplicates() {
    let dir = temp_dir();
    let bash = make_exe(&dir, "bash");
    let zsh = make_exe(&dir, "zsh");
    let bash_link = dir.join("bash-again");
    symlink(&bash, &bash_link).unwrap();
    let me = make_exe(&dir, runtime::SELF_NAME);
    let listed = vec![
      bash.clone(),
      me.clone(),
      dir.join("missing"),
      bash_link,
      zsh.clone(),
      bash.clone(),
    ];
    assert_eq!(shell_choices(listed, Some(&me)), [bash, zsh]);
  }

  #[test]
  fn default_prefers_configured_then_env_then_account() {
    let dir = temp_dir();
    let a = make_exe(&dir, "a");
    let b = make_exe(&dir, "b");
    let c = make_exe(&dir, "c");
    let me = make_exe(&dir, runtime::SELF_NAME);
    assert_eq!(default_shell(Some(&a), Some(&b), Some(&c), Some(&me), true), a);
    assert_eq!(default_shell(None, Some(&b), Some(&c), Some(&me), true), b);
    assert_eq!(
      default_shell(Some(&dir.join("gone")), Some(&me), Some(&c), Some(&me), true),
      c
    );
    assert_eq!(
      default_shell(None, Some(&me), Some(&me), Some(&me), true),
      PathBuf::from("/bin/zsh")
    );
    assert_eq!(default_shell(None, None, None, None, false), PathBuf::from("/bin/bash"));
  }

  #[test]
  fn current_is_the_default_without_the_platform_fallback() {
    let dir = temp_dir();
    let a = make_exe(&dir, "a");
    let me = make_exe(&dir, runtime::SELF_NAME);
    assert_eq!(current_shell(None, Some(&me), Some(&a), Some(&me)), Some(a));
    assert_eq!(current_shell(None, Some(&me), None, Some(&me)), None);
  }

  #[test]
  fn list_marks_the_current_shell_by_file() {
    let dir = temp_dir();
    let zsh = make_exe(&dir, "zsh");
    let bash = make_exe(&dir, "bash");
    let zsh_link = dir.join("zsh-again");
    symlink(&zsh, &zsh_link).unwrap();
    let plain = Style::PLAIN;
    assert_eq!(
      choice_line(7, &zsh, Some(&zsh), plain),
      format!("  7) {} (current)", zsh.display())
    );
    assert_eq!(
      choice_line(7, &zsh, Some(&zsh_link), plain),
      format!("  7) {} (current)", zsh.display())
    );
    assert_eq!(
      choice_line(1, &bash, Some(&zsh), plain),
      format!("  1) {}", bash.display())
    );
    assert_eq!(choice_line(1, &bash, None, plain), format!("  1) {}", bash.display()));
  }

  #[test]
  fn list_line_in_color() {
    let color = Style::for_terminal(None, Some(OsStr::new("xterm-256color")));
    let zsh = Path::new("/no/such/zsh");
    assert_eq!(
      choice_line(2, zsh, Some(zsh), color),
      "  \x1b[2m2)\x1b[0m \x1b[36m/no/such/zsh\x1b[0m \x1b[32m(current)\x1b[0m"
    );
  }

  #[test]
  fn color_is_off_for_no_color_and_dumb_terminals() {
    let on = Style::for_terminal(None, None);
    assert_ne!(on, Style::PLAIN);
    assert_eq!(on.bold("hi"), "\x1b[1mhi\x1b[0m");
    assert_eq!(Style::for_terminal(Some(OsStr::new("1")), None), Style::PLAIN);
    assert_eq!(Style::for_terminal(None, Some(OsStr::new("dumb"))), Style::PLAIN);
    // An empty NO_COLOR doesn't count, per no-color.org.
    assert_eq!(Style::for_terminal(Some(OsStr::new("")), None), on);
    assert_eq!(Style::PLAIN.yellow("hi"), "hi");
  }

  #[test]
  fn logo_matches_the_readme() {
    assert!(include_str!("../../README.md").contains(LOGO));
    assert_eq!(LOGO.lines().count(), 6);
  }

  #[test]
  fn yes_is_only_y_or_yes() {
    for yes in ["y", "Y", " yes \n", "YES"] {
      assert!(is_yes(yes), "{yes:?}");
    }
    for no in ["", "\n", "n", "no", "yep", "sure"] {
      assert!(!is_yes(no), "{no:?}");
    }
  }

  #[test]
  fn choice_accepts_enter_number_and_path() {
    let choices = ["/bin/bash", "/bin/zsh"].map(PathBuf::from);
    let default = Path::new("/bin/sh");
    assert_eq!(parse_choice("\n", &choices, default), Some(PathBuf::from("/bin/sh")));
    assert_eq!(parse_choice(" 2 ", &choices, default), Some(PathBuf::from("/bin/zsh")));
    assert_eq!(parse_choice("0", &choices, default), None);
    assert_eq!(parse_choice("3", &choices, default), None);
    assert_eq!(
      parse_choice("/opt/fish", &choices, default),
      Some(PathBuf::from("/opt/fish"))
    );
    assert_eq!(parse_choice("fish", &choices, default), None);
  }

  #[test]
  fn write_config_is_atomic_and_round_trips() {
    let dir = temp_dir();
    let path = dir.join("nested").join("foley").join("shell");
    write_config(&path, Path::new("/bin/zsh")).unwrap();
    write_config(&path, Path::new("/usr/bin/fish")).unwrap();
    let text = fs::read(&path).unwrap();
    assert_eq!(runtime::parse_config(&text), Some(PathBuf::from("/usr/bin/fish")));
    let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().collect();
    assert_eq!(leftovers.len(), 1, "temp file left behind");
  }

  #[test]
  fn quotes_only_paths_that_need_it() {
    assert_eq!(
      sh_quote(Path::new("/home/u/.local/bin/foley-shell")),
      "/home/u/.local/bin/foley-shell"
    );
    assert_eq!(sh_quote(Path::new("/Users/a b/it's")), r"'/Users/a b/it'\''s'");
  }
}
