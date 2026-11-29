//! What foley-shell decides before it `exec`s: which shell to run, and whether to run it inside foley. Everything
//! here is a function of its inputs (plus reads of the filesystem), so it can be tested without a terminal.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The file name of this binary. A configured shell with this name is never accepted, so foley-shell can't end up
/// running itself in a loop.
pub const SELF_NAME: &str = "foley-shell";

/// Shells tried, in order, when none is configured or the configured one can't be used.
pub const FALLBACKS: [&str; 3] = ["/bin/zsh", "/bin/bash", "/bin/sh"];

/// Where the chosen shell is stored: `$XDG_CONFIG_HOME/foley/shell`, or `~/.config/foley/shell` when
/// `XDG_CONFIG_HOME` is unset, empty or relative.
pub fn config_path(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
  let absolute = |dir: &&OsStr| Path::new(dir).is_absolute();
  match xdg.filter(absolute) {
    Some(xdg) => Some(Path::new(xdg).join("foley").join("shell")),
    None => home
      .filter(absolute)
      .map(|home| Path::new(home).join(".config").join("foley").join("shell")),
  }
}

/// The shell named by the config file: its first non-blank line, trimmed, if that is an absolute path.
pub fn parse_config(text: &[u8]) -> Option<PathBuf> {
  let line = text
    .split(|&b| b == b'\n')
    .map(<[u8]>::trim_ascii)
    .find(|line| !line.is_empty())?;
  let path = PathBuf::from(OsString::from_vec(line.to_vec()));
  path.is_absolute().then_some(path)
}

/// Whether `candidate` is foley-shell itself: by file name, or by canonical path equal to `me` (this binary's
/// canonical path), which also catches symlinks to it.
pub fn is_self(candidate: &Path, me: Option<&Path>) -> bool {
  let named_self = |path: &Path| path.file_name() == Some(OsStr::new(SELF_NAME));
  if named_self(candidate) {
    return true;
  }
  match candidate.canonicalize() {
    Ok(real) => named_self(&real) || me == Some(real.as_path()),
    Err(_) => false,
  }
}

/// Whether `path` names a file that can be executed (following symlinks).
pub fn is_executable(path: &Path) -> bool {
  path
    .metadata()
    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Whether `path` can be used as the underlying shell: absolute, an executable file, and not foley-shell.
pub fn usable_shell(path: &Path, me: Option<&Path>) -> bool {
  path.is_absolute() && is_executable(path) && !is_self(path, me)
}

/// The shell to run, and the line to tell the user when it isn't the configured one.
#[derive(Debug, PartialEq)]
pub struct Resolved {
  pub shell: PathBuf,
  pub notice: Option<String>,
}

/// Picks the shell to run: the configured one if usable, otherwise the first existing fallback. Never fails.
pub fn resolve_shell(configured: Option<PathBuf>, me: Option<&Path>) -> Resolved {
  let problem = match configured {
    Some(shell) if usable_shell(&shell, me) => return Resolved { shell, notice: None },
    Some(shell) => format!("can't use the configured shell {}", shell.display()),
    None => "no shell configured".to_string(),
  };
  let shell = FALLBACKS
    .iter()
    .map(PathBuf::from)
    .find(|shell| usable_shell(shell, me))
    .unwrap_or_else(|| PathBuf::from("/bin/sh"));
  let notice = format!(
    "foley-shell: {problem}, using {} (run foley-shell --setup)",
    shell.display()
  );
  Resolved {
    shell,
    notice: Some(notice),
  }
}

/// Whether the arguments are those of a plain interactive or login start: each one is `-l`, `--login` or `-i`
/// (no arguments at all also counts). Anything else, like `-c cmd` or a script, means a non-interactive use.
pub fn login_args(args: &[OsString]) -> bool {
  args
    .iter()
    .all(|arg| matches!(arg.to_str(), Some("-l" | "--login" | "-i")))
}

/// Whether our `argv[0]` follows the login convention of `login`, sshd and terminal apps: a leading `-`.
pub fn is_login_argv0(argv0: &OsStr) -> bool {
  argv0.as_bytes().first() == Some(&b'-')
}

/// The `argv[0]` to give the underlying shell: its file name, with a leading `-` when we were started as a login
/// shell, so it knows to act as one.
pub fn shell_argv0(shell: &Path, login: bool) -> OsString {
  let name = shell.file_name().unwrap_or(shell.as_os_str());
  let mut argv0 = OsString::from(if login { "-" } else { "" });
  argv0.push(name);
  argv0
}

/// Everything the wrap-or-pass-through decision depends on.
#[derive(Debug, Clone)]
pub struct Facts {
  /// Our arguments, without `argv[0]`.
  pub args: Vec<OsString>,
  pub stdin_tty: bool,
  pub stdout_tty: bool,
  /// `FOLEY` is set and non-empty: we are already inside foley.
  pub nested: bool,
  /// The foley binary, if one was found.
  pub foley: Option<PathBuf>,
  /// ALSA can be loaded, which foley needs to start on Linux. Always true elsewhere.
  pub alsa: bool,
}

#[derive(Debug, PartialEq)]
pub enum Plan {
  /// `exec foley <shell> -l`.
  Wrap(PathBuf),
  /// `exec <shell> <args>`.
  PassThrough,
}

/// Whether to run the shell inside foley: only for a plain interactive start in a terminal, not inside foley
/// already, with foley present and able to start.
pub fn decide(facts: &Facts) -> Plan {
  let wanted = login_args(&facts.args) && facts.stdin_tty && facts.stdout_tty && !facts.nested;
  match &facts.foley {
    Some(foley) if wanted && facts.alsa => Plan::Wrap(foley.clone()),
    _ => Plan::PassThrough,
  }
}

/// The first executable named `name` in `dirs`.
pub fn find_program(name: &str, dirs: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
  dirs
    .into_iter()
    .filter(|dir| dir.is_absolute())
    .map(|dir| dir.join(name))
    .find(|path| is_executable(path))
}

/// Whether foley could start: on Linux it links ALSA dynamically, and without `libasound.so.2` the loader kills it
/// before it runs. Checked with `dlopen`, which is cheap; the handle is closed again.
#[cfg(target_os = "linux")]
pub fn alsa_available() -> bool {
  let name = c"libasound.so.2";
  // SAFETY: `name` is a valid C string; a non-null handle is closed exactly once.
  unsafe {
    let mut handle = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_NOLOAD);
    if handle.is_null() {
      handle = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY);
    }
    if handle.is_null() {
      return false;
    }
    libc::dlclose(handle);
  }
  true
}

#[cfg(not(target_os = "linux"))]
pub fn alsa_available() -> bool {
  true
}

#[cfg(test)]
pub mod testutil {
  use std::fs;
  use std::os::unix::fs::PermissionsExt;
  use std::path::{Path, PathBuf};
  use std::sync::atomic::{AtomicU32, Ordering};

  /// A new, empty directory under the system temp directory.
  pub fn temp_dir() -> PathBuf {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("foley-shell-test-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // Canonical, so comparisons with canonicalized paths hold (macOS's /var is a symlink).
    dir.canonicalize().unwrap()
  }

  /// Creates an executable file `name` in `dir`.
  pub fn make_exe(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
  }
}

#[cfg(test)]
mod tests {
  use super::testutil::{make_exe, temp_dir};
  use super::*;
  use std::fs;
  use std::os::unix::fs::symlink;

  fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
  }

  #[test]
  fn config_path_prefers_xdg_and_ignores_empty() {
    let home = Some(OsStr::new("/home/u"));
    assert_eq!(
      config_path(Some(OsStr::new("/x")), home),
      Some(PathBuf::from("/x/foley/shell"))
    );
    assert_eq!(
      config_path(Some(OsStr::new("")), home),
      Some(PathBuf::from("/home/u/.config/foley/shell"))
    );
    assert_eq!(
      config_path(Some(OsStr::new("rel")), home),
      Some(PathBuf::from("/home/u/.config/foley/shell"))
    );
    assert_eq!(
      config_path(None, home),
      Some(PathBuf::from("/home/u/.config/foley/shell"))
    );
    assert_eq!(config_path(None, None), None);
    assert_eq!(config_path(None, Some(OsStr::new(""))), None);
  }

  #[test]
  fn parse_config_trims_and_needs_absolute() {
    assert_eq!(parse_config(b"  /bin/zsh \r\n"), Some(PathBuf::from("/bin/zsh")));
    assert_eq!(
      parse_config(b"\n\n/bin/bash\n/bin/sh\n"),
      Some(PathBuf::from("/bin/bash"))
    );
    assert_eq!(parse_config(b"zsh\n"), None);
    assert_eq!(parse_config(b""), None);
    assert_eq!(parse_config(b"  \n "), None);
  }

  #[test]
  fn self_is_rejected_by_name_and_by_symlink() {
    let dir = temp_dir();
    let me = make_exe(&dir, "real-binary");
    let other = make_exe(&dir, "zsh");
    let link = dir.join("fs");
    symlink(&me, &link).unwrap();
    assert!(is_self(&link, Some(&me)));
    assert!(is_self(&me, Some(&me)));
    assert!(is_self(Path::new("/nowhere/foley-shell"), None));
    assert!(!is_self(&other, Some(&me)));

    // A symlink to a binary named foley-shell, even when current_exe isn't known.
    let named = make_exe(&dir, SELF_NAME);
    let link2 = dir.join("myshell");
    symlink(&named, &link2).unwrap();
    assert!(is_self(&link2, None));
    assert!(!usable_shell(&link2, None));
  }

  #[test]
  fn usable_shell_needs_an_absolute_executable() {
    let dir = temp_dir();
    let exe = make_exe(&dir, "bash");
    let plain = dir.join("text");
    fs::write(&plain, "x").unwrap();
    assert!(usable_shell(&exe, None));
    assert!(!usable_shell(&plain, None));
    assert!(!usable_shell(&dir, None));
    assert!(!usable_shell(&dir.join("missing"), None));
    assert!(!usable_shell(Path::new("sh"), None));
  }

  #[test]
  fn resolve_falls_back_when_config_missing_broken_or_self() {
    let dir = temp_dir();
    let good = make_exe(&dir, "fish");
    let me = make_exe(&dir, SELF_NAME);
    let fallback = FALLBACKS
      .iter()
      .map(PathBuf::from)
      .find(|p| usable_shell(p, None))
      .unwrap();

    let ok = resolve_shell(Some(good.clone()), Some(&me));
    assert_eq!(
      ok,
      Resolved {
        shell: good,
        notice: None
      }
    );

    for configured in [None, Some(dir.join("missing")), Some(me.clone())] {
      let resolved = resolve_shell(configured, Some(&me));
      assert_eq!(resolved.shell, fallback);
      let notice = resolved.notice.unwrap();
      assert!(notice.starts_with("foley-shell: "), "{notice}");
      assert!(notice.ends_with("(run foley-shell --setup)"), "{notice}");
    }
    assert!(
      resolve_shell(None, None)
        .notice
        .unwrap()
        .contains("no shell configured")
    );
  }

  fn interactive(args: &[&str]) -> Facts {
    Facts {
      args: os(args),
      stdin_tty: true,
      stdout_tty: true,
      nested: false,
      foley: Some(PathBuf::from("/x/foley")),
      alsa: true,
    }
  }

  #[test]
  fn decide_wraps_only_plain_login_in_terminal() {
    let wrap = Plan::Wrap(PathBuf::from("/x/foley"));
    for args in [&[][..], &["-l"], &["--login"], &["-i"], &["--login", "-i"]] {
      assert_eq!(decide(&interactive(args)), wrap, "{args:?}");
    }
    for args in [&["-c", "ls"][..], &["-l", "-c", "ls"], &["script.sh"], &["-s"]] {
      assert_eq!(decide(&interactive(args)), Plan::PassThrough, "{args:?}");
    }
    let tweaks: [fn(&mut Facts); 5] = [
      |f| f.stdin_tty = false,
      |f| f.stdout_tty = false,
      |f| f.nested = true,
      |f| f.foley = None,
      |f| f.alsa = false,
    ];
    for tweak in tweaks {
      let mut facts = interactive(&["-l"]);
      tweak(&mut facts);
      assert_eq!(decide(&facts), Plan::PassThrough, "{facts:?}");
    }
  }

  #[test]
  fn argv0_uses_dash_for_login() {
    assert!(is_login_argv0(OsStr::new("-foley-shell")));
    assert!(!is_login_argv0(OsStr::new("/home/u/.local/bin/foley-shell")));
    assert!(!is_login_argv0(OsStr::new("")));
    assert_eq!(shell_argv0(Path::new("/bin/zsh"), true), "-zsh");
    assert_eq!(shell_argv0(Path::new("/opt/homebrew/bin/fish"), false), "fish");
  }

  #[test]
  fn find_program_searches_dirs_in_order() {
    let a = temp_dir();
    let b = temp_dir();
    fs::write(a.join("foley"), "not executable").unwrap();
    let found = make_exe(&b, "foley");
    let dirs = [PathBuf::from("relative"), a.clone(), b.clone()];
    assert_eq!(find_program("foley", dirs), Some(found));
    assert_eq!(find_program("foley", [a]), None);
  }
}
