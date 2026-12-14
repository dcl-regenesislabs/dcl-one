#!/usr/bin/env bash
# rustfmt over the members of the catalyst workspace.
#
#   tooling/dev-fmt.sh [--check] [-p PACKAGE]...
#
# With no -p it takes every workspace member. It does not use `cargo fmt --all`, because that
# also formats path dependencies outside the workspace: library/vendor/rusty_enet must stay
# byte-exact for tooling/enet-provenance.py.
set -euo pipefail
manifest="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/services/catalyst/Cargo.toml"
check=()
packages=()
while [ $# -gt 0 ]; do
  case "$1" in
    --check) check=(--check) ;;
    -p) packages+=(-p "$2"); shift ;;
    *) echo "usage: $0 [--check] [-p PACKAGE]..." >&2; exit 2 ;;
  esac
  shift
done
if [ ${#packages[@]} -eq 0 ]; then
  while read -r name; do packages+=(-p "$name"); done < <(
    cargo metadata --manifest-path "$manifest" --no-deps --format-version 1 |
      python3 -c 'import json, sys; print("\n".join(sorted(p["name"] for p in json.load(sys.stdin)["packages"])))'
  )
fi
exec cargo fmt --manifest-path "$manifest" "${packages[@]}" "${check[@]}"
