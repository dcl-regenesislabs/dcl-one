#!/bin/sh
# Runs doctor-dcl.rs with the given arguments (`help` lists them). When rust-script is missing,
# installs it after asking, and installs rustup and cargo first when they are missing too.
# POSIX sh: macOS, Linux and Git Bash on Windows.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
DCL_ONE_ROOT=$(dirname "$here")
export DCL_ONE_ROOT
cargo_bin=${CARGO_HOME:-$HOME/.cargo}/bin

ask() {
  printf '%s\n  Command: %s\nRun it? [y/N] ' "$1" "$2"
  read -r answer || answer=
  case $answer in
    y | Y | yes | YES | Yes) return 0 ;;
    *) return 1 ;;
  esac
}

case ":$PATH:" in
  *":$cargo_bin:"*) ;;
  *) if [ -d "$cargo_bin" ]; then PATH=$cargo_bin:$PATH; fi ;;
esac

if ! command -v rust-script > /dev/null 2>&1; then
  if ! command -v cargo > /dev/null 2>&1; then
    case $(uname -s) in
      MINGW* | MSYS* | CYGWIN*)
        rustup_install='winget install --id Rustlang.Rustup -e'
        echo 'Rust on Windows links with the Visual Studio C++ Build Tools; without them, install them first:'
        echo '  winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"'
        ;;
      *) rustup_install="curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y" ;;
    esac
    if ! ask 'doctor-dcl needs rust-script, which needs cargo; rustup and cargo are not installed.' "$rustup_install"; then
      echo 'doctor-dcl: rustup not installed; see https://rustup.rs' >&2
      exit 1
    fi
    sh -c "$rustup_install"
    PATH=$cargo_bin:$PATH
    command -v cargo > /dev/null 2>&1 || {
      echo "doctor-dcl: cargo is still not on PATH; open a new shell and run this again" >&2
      exit 1
    }
  fi
  if ! ask 'doctor-dcl needs rust-script, which is not installed.' 'cargo install rust-script --locked'; then
    echo 'doctor-dcl: rust-script not installed' >&2
    exit 1
  fi
  cargo install rust-script --locked
fi

exec rust-script "$here/doctor-dcl.rs" "$@"
