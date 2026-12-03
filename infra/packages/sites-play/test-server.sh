# Exercise two releases through the same assembly and executable as the Sites package.
testPlayServer() (
  set -eu
  local built=$1 node=$2 testFile=$3 scratch release
  scratch=$(mktemp -d)
  trap 'rm -rf "$scratch"' EXIT
  for release in A B; do
    local root="$scratch/$release" artifact="$scratch/artifact-$release" client="$scratch/client-$release"
    "$node" "$testFile" seed "$artifact" "$client" "$release"
    mkdir -p "$root/build"
    ln -s "$built/build/server" "$root/build/server"
    ln -s "$built/node_modules" "$root/node_modules"
    assemblePlayServer "$root" "$client" "$artifact" "$node"
    if [[ -e "$root/build/client/play/engine" || -L "$root/build/client/play/engine" ]]; then
      echo "The general static tree exposes the engine" >&2
      return 1
    fi
  done
  mkdir -p "$scratch/conflicting-client/engine"
  if assemblePlayServer "$scratch/conflict" "$scratch/conflicting-client" "$artifact" "$node"; then
    echo "The general static tree accepted a second engine" >&2
    return 1
  fi
  "$node" "$testFile" check "$scratch/A" "$scratch/B"
)
