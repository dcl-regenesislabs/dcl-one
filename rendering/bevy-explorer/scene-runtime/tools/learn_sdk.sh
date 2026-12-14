#!/usr/bin/env sh
# Learn what the rewrite knows of one build of the SDK, from that SDK itself: the tables
# scene_rewrite/tables/<table> and <table>.dev, which are how the rewrite knows a production
# bundle and a bundle with its names kept.
#
#   sh tools/learn_sdk.sh <build> <table>
#
# <build> is a build of rewrite-inputs/builds.tsv, which says which SDK it is and what a scene
# of it is bundled with; it is built first where it has not been (build_rewrite_inputs.sh,
# which fetches that SDK's packages from the registry where it has not got them). <table> is
# what the tables are to call the SDK: a release's number, or a build's number and the start of
# its commit (7.33.1-76c9960).
#
# The SDK is bundled whole with its names kept (build_sdk_reference.js, into
# built/rewrite/work/reference/<build>), and `scene_rewrite learn` reads the functions the
# rewrite replaces out of that. A table that comes out the same as another, file for file, says
# nothing new: the rewrite knows each function by any table that has it. The script says where
# that is so, and such a table can be deleted. So can one all of whose files are in other
# tables between them, which `diff -rq` against the likeliest tables shows.
#
# After it: build the test bundles again (build_rewrite_inputs.sh <build>), add the build to
# the tests that play them (source/crates/dcl_wasmtime/src/wasm_guest/tests/retrofit.rs), and
# pack the tables for a client (`just scene-runtime`).
#
# Needs Node 24. The rewrite is built where it has not been.
set -eu
cd "$(dirname "$0")/.."
guests=$(pwd)
work=$guests/built/rewrite/work
rewriter=$guests/scene_rewrite/target/release/scene_rewrite
tables=$guests/scene_rewrite/tables

fail() {
    echo "learn_sdk: $*" >&2
    exit 1
}

[ $# -eq 2 ] || fail "usage: learn_sdk.sh <build> <table>"
build=$1
table=$2
case $table in
*.dev) fail "a table's name does not end .dev: that is the name of its second table" ;;
esac

command -v node >/dev/null || fail "node is not on the path"
if [ ! -x "$rewriter" ]; then
    cargo build --release --locked --offline --manifest-path "$guests/scene_rewrite/Cargo.toml"
fi
if [ ! -d "$work/scenes/$build/node_modules" ]; then
    sh "$guests/tools/build_rewrite_inputs.sh" "$build"
fi

reference=$work/reference/$build
mkdir -p "$reference"
node "$guests/tools/build_sdk_reference.js" "$work/scenes/$build" "$reference" >"$reference/build.log" 2>&1 ||
    fail "the reference was not built: $reference/build.log"
"$rewriter" learn "$reference/reference.twin.js" "$table" "$tables"
"$rewriter" learn "$reference/reference.dev.js" "$table.dev" "$tables"

for learnt in "$table" "$table.dev"; do
    for other in "$tables"/*/; do
        other=$(basename "$other")
        if [ "$other" != "$learnt" ] && diff -rq "$tables/$learnt" "$tables/$other" >/dev/null 2>&1; then
            echo "$learnt is the same as $other, file for file"
        fi
    done
done
