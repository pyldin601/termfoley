#!/bin/sh
# Installs termfoley (the `foley` and `foley-shell` commands) from the latest GitHub release:
#
#   curl -fsSL https://raw.githubusercontent.com/pyldin601/termfoley/master/install.sh | sh
#
# Installs into ~/.local/bin without sudo and never edits your dotfiles. Settings, all optional:
#   FOLEY_INSTALL_DIR  where to install (default ~/.local/bin)
#   FOLEY_VERSION      a release tag to install, such as v0.2.0 (default: the latest)
#   FOLEY_NO_SETUP=1   don't offer to set up shell integration (`foley-shell --setup`)
#   FOLEY_ARCHIVE      install from this local archive instead of downloading (for testing)
set -eu

repo=https://github.com/pyldin601/termfoley

say() { printf 'termfoley: %s\n' "$*" >&2; }
die() { say "$*"; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }

detect_target() {
  case "$(uname -s)" in
    Darwin) os=apple-darwin ;;
    Linux) os=unknown-linux-gnu ;;
    *) die "no prebuilt binary for $(uname -s); try: cargo install --git $repo" ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    arm64 | aarch64) arch=aarch64 ;;
    *) die "no prebuilt binary for $(uname -m); try: cargo install --git $repo" ;;
  esac
  if [ "$os" = apple-darwin ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ]; then
    arch=aarch64 # running under Rosetta on Apple Silicon
  fi
  if [ "$os" = unknown-linux-gnu ]; then
    if ls /lib/ld-musl-* >/dev/null 2>&1 || ldd --version 2>&1 | grep -qi musl; then
      die "musl systems (such as Alpine) aren't supported by the prebuilt binaries; try: cargo install --git $repo"
    fi
    glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null | sed 's/^glibc //')
    case "$glibc" in
      2.* | [3-9].*) ;;
      *) die "can't tell the glibc version; the binaries need glibc 2.35+; try: cargo install --git $repo" ;;
    esac
    minor=${glibc#2.}
    minor=${minor%%.*}
    if [ "${glibc%%.*}" = 2 ] && [ "$minor" -lt 35 ]; then
      die "glibc $glibc is older than 2.35, which the binaries need; try: cargo install --git $repo"
    fi
    if ! { ldconfig -p 2>/dev/null || /sbin/ldconfig -p 2>/dev/null; } | grep -q 'libasound\.so\.2'; then
      say "warning: foley needs ALSA: install libasound2 (Debian, Ubuntu) or alsa-lib (Fedora)"
    fi
  fi
  target="$arch-$os"
}

fetch() { # fetch <url> <file>
  if has curl; then curl -fsSL -o "$2" "$1"; else wget -q -O "$2" "$1"; fi
}

latest_tag() {
  if has curl; then
    headers=$(curl -fsSI "$repo/releases/latest") || die "can't reach $repo"
  else
    headers=$(wget -S --spider --max-redirect=0 "$repo/releases/latest" 2>&1 || true)
  fi
  tag=$(printf '%s\n' "$headers" | tr -d '\r' | sed -n 's|^ *[Ll]ocation: [^ ]*/releases/tag/\([^ ]*\).*|\1|p' | tail -1)
  [ -n "$tag" ] || die "no termfoley release found at $repo/releases"
  printf '%s\n' "$tag"
}

sha256() {
  if has sha256sum; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

verify() { # verify <archive> <checksum file>
  expected=$(cut -d ' ' -f 1 <"$2")
  [ "$(sha256 "$1")" = "$expected" ] || die "checksum mismatch for $(basename "$1"); not installing"
}

install_bins() { # install_bins <unpacked dir> <install dir>
  mkdir -p "$2"
  for bin in foley foley-shell; do
    [ -f "$1/$bin" ] || die "the archive has no $bin"
    # Copy next to the old binary, then rename over it, so a running foley-shell keeps working.
    cp "$1/$bin" "$2/.$bin.new.$$"
    chmod 755 "$2/.$bin.new.$$"
    mv -f "$2/.$bin.new.$$" "$2/$bin"
  done
}

path_hint() { # path_hint <install dir>
  case ":$PATH:" in *":$1:"*) return ;; esac
  say "$1 isn't on your PATH; add it and open a new terminal:"
  case "${SHELL##*/}" in
    zsh) say "  echo 'export PATH=\"$1:\$PATH\"' >> ~/.zshrc" ;;
    fish) say "  fish_add_path $1" ;;
    bash)
      say "  echo 'export PATH=\"$1:\$PATH\"' >> ~/.bashrc"
      if [ "$(uname -s)" = Darwin ]; then say "  echo 'export PATH=\"$1:\$PATH\"' >> ~/.bash_profile"; fi
      ;;
    *) say "  export PATH=\"$1:\$PATH\"  (in your shell's startup file)" ;;
  esac
}

ask_yes() { # ask_yes <question>: Enter or y is yes; asks on the terminal, since stdin is this script
  printf 'termfoley: %s [Y/n] ' "$1" >/dev/tty
  read -r answer </dev/tty || answer=n
  case "$answer" in "" | [Yy] | [Yy][Ee][Ss]) return 0 ;; *) return 1 ;; esac
}

run_setup() { # run_setup <install dir>
  config="${XDG_CONFIG_HOME:-$HOME/.config}/foley/shell"
  if [ -f "$config" ]; then
    say "kept your shell integration (change it: foley-shell --setup)"
  elif [ "${FOLEY_NO_SETUP:-}" = 1 ] || ! (: </dev/tty) 2>/dev/null; then
    say "for sounds in every terminal, run: foley-shell --setup"
  elif ask_yes "Set up shell integration (foley in every new terminal)?"; then
    "$1/foley-shell" --setup </dev/tty || say "setup didn't finish; retry with: foley-shell --setup"
  else
    say "skipped; run foley-shell --setup any time"
  fi
}

main() {
  dir=${FOLEY_INSTALL_DIR:-$HOME/.local/bin}
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  if [ -n "${FOLEY_ARCHIVE:-}" ]; then
    archive=$FOLEY_ARCHIVE
    [ ! -f "$archive.sha256" ] || verify "$archive" "$archive.sha256"
  else
    has curl || has wget || die "needs curl or wget"
    detect_target
    tag=${FOLEY_VERSION:-$(latest_tag)}
    name="termfoley-$tag-$target.tar.gz"
    say "downloading $name"
    fetch "$repo/releases/download/$tag/$name" "$tmp/$name" || die "can't download $name (is $tag a release?)"
    fetch "$repo/releases/download/$tag/$name.sha256" "$tmp/$name.sha256" || die "can't download $name.sha256"
    verify "$tmp/$name" "$tmp/$name.sha256"
    archive="$tmp/$name"
  fi
  mkdir "$tmp/unpacked"
  tar -xzf "$archive" -C "$tmp/unpacked"
  install_bins "$(dirname "$(find "$tmp/unpacked" -type f -name foley | head -1)")" "$dir"
  if version=$("$dir/foley" --version 2>/dev/null); then
    say "installed $version to $dir"
  else
    say "installed to $dir"
    say "warning: foley doesn't start; it needs ALSA: libasound2 (Debian, Ubuntu) or alsa-lib (Fedora)"
  fi
  path_hint "$dir"
  run_setup "$dir"
}

main "$@"
