# Link the public Play files and launch Sites with the matching verified artifact.
assemblePlayServer() {
  local root=$1 client=$2 artifact=$3 node=$4 entry name
  mkdir -p "$root/build/client/play" "$root/bin"
  for entry in "$client"/* "$artifact"/*; do
    [[ -e "$entry" || -L "$entry" ]] || continue
    name=${entry##*/}
    case "$entry" in
      "$artifact/engine"|"$artifact/avatar-preview") continue ;;
      "$client/engine") echo "Sites client cannot supply /play/engine" >&2; return 1 ;;
    esac
    if [[ -e "$root/build/client/play/$name" || -L "$root/build/client/play/$name" ]]; then
      echo "Duplicate Play asset: $name" >&2
      return 1
    fi
    ln -s "$entry" "$root/build/client/play/$name" || return 1
  done
  makeWrapper "$node" "$root/bin/sites-server" \
    --add-flags "$root/node_modules/@react-router/serve/bin.cjs $root/build/server/index.js" \
    --set-default SITES_STATE_DIR /data \
    --set PLAY_WEB_DIR "$artifact" \
    --chdir "$root"
}
