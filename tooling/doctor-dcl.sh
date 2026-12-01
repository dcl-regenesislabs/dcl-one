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

# The rust-script version tooling/versions.toml pins.
rust_script_version=$(awk '{ sub(/\r$/, "") } /^\[/ { in_tool = ($0 == "[tools.rust-script]") }
  in_tool && $1 == "version" { gsub(/"/, "", $3); print $3; exit }' "$DCL_ONE_ROOT/tooling/versions.toml")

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
  if [ -z "$rust_script_version" ]; then
    echo 'doctor-dcl: tooling/versions.toml names no rust-script version' >&2
    exit 1
  fi
  if ! command -v cc > /dev/null 2>&1; then
    case $(uname -s) in
      Darwin) echo 'cargo install links with a C compiler, which is not installed: run xcode-select --install first.' ;;
      Linux) echo 'cargo install links with a C compiler, which is not installed: install build-essential (or your distribution'"'"'s gcc) first.' ;;
    esac
  fi
  rust_script_install="cargo install rust-script --version $rust_script_version --locked"
  if ! ask 'doctor-dcl needs rust-script, which is not installed.' "$rust_script_install"; then
    echo 'doctor-dcl: rust-script not installed' >&2
    exit 1
  fi
  $rust_script_install
fi

exec rust-script "$here/doctor-dcl.rs" "$@"
