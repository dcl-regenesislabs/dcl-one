#!/usr/bin/env sh
# Build the bundles the tests of the rewrite play (`tests/retrofit.rs`) into built/rewrite/:
# `ui-compare` built as a production bundle with other builds of the SDK, and each of those
# bundles rewritten onto the guest's native core.
#
#   ui-compare-<build>.prod.js          what that SDK's `sdk-commands build --production` makes
#   ui-compare-<build>.core.js          that bundle, rewritten (`scene_rewrite rewrite`)
#   ui-compare-<build>.core-<flag>.js   rewritten with one of the rewrite's flags
#
#   sh tools/build_rewrite_inputs.sh                      every build of builds.tsv
#   sh tools/build_rewrite_inputs.sh 7.24.3 rel-7.33.0    those builds of it
#   sh tools/build_rewrite_inputs.sh --releases <list>    the releases of a list, a line each:
#                                                         the release, a tab, its flavour
#
# What is built is described in rewrite-inputs/: the builds (builds.tsv), the source
# each generation of the SDK can bundle (flavours.tsv, <flavour>.patch), the files a build lays
# over the scene (a folder each), the SDKs that are installed whole (installs/) and every
# release there is a list of (releases.tsv, for `--releases`).
#
# Everything but the bundles is under built/rewrite/work/:
#   installs/<install>/   an SDK installed whole, by `npm ci` from its lock
#   sdk/<version>/        the node_modules of an SDK that is not installed whole: its four
#                         packages unpacked, and links to an install for the rest
#   tarballs/<version>/   those four packages as the registry has them (`npm pack`: nothing of
#                         theirs is run). DCL_SDK_TARBALLS names a folder laid out the same,
#                         looked in first: a version found there is not fetched.
#   scenes/<build>/       the scene a build is made from, made again each time
#   logs/
#
# Needs Node 24 and npm on the path, and the library a rewritten bundle is given
# (`node rewrite-library/build.js`). The rewrite is built where it has not been.
set -eu
cd "$(dirname "$0")/.."
guests=$(pwd)
inputs=$guests/rewrite-inputs
out=$guests/built/rewrite
work=$out/work
rewriter=$guests/scene_rewrite/target/release/scene_rewrite
tables=$guests/scene_rewrite/tables
library=$guests/rewrite-library/out/library.js
# the install a release of a list is built with
base=7.30.2c

fail() {
    echo "build_rewrite_inputs: $*" >&2
    exit 1
}

names=
list=
while [ $# -gt 0 ]; do
    case $1 in
    --releases)
        [ $# -ge 2 ] || fail "--releases takes a list"
        list=$2
        shift 2
        ;;
    -*) fail "usage: build_rewrite_inputs.sh [--releases <list>] [<build>...]" ;;
    *)
        names="$names $1"
        shift
        ;;
    esac
done

command -v node >/dev/null || fail "node is not on the path"
[ -f "$library" ] || fail "rewrite-library/out/library.js is not built: node rewrite-library/build.js"
if [ ! -x "$rewriter" ]; then
    cargo build --release --locked --offline --manifest-path "$guests/scene_rewrite/Cargo.toml"
fi
mkdir -p "$work/logs" "$work/scenes"

# <install>: that SDK installed whole under work/, where its lock is not installed already
installed() {
    into=$work/installs/$1
    [ -f "$inputs/installs/$1/package-lock.json" ] || fail "no install called $1"
    if cmp -s "$inputs/installs/$1/package-lock.json" "$into/.installed"; then
        return
    fi
    rm -rf "$into"
    mkdir -p "$into"
    cp "$inputs/installs/$1/package.json" "$inputs/installs/$1/package-lock.json" "$into/"
    echo "installing the SDK $1"
    (cd "$into" && npm ci --ignore-scripts --no-audit --no-fund >"$work/logs/install-$1.log" 2>&1) ||
        fail "npm ci of installs/$1 failed: $work/logs/install-$1.log"
    cp "$inputs/installs/$1/package-lock.json" "$into/.installed"
}

# <version>: `tarballs` set to the folder with that SDK's four packages, fetched where no
# folder has them
packed() {
    for tarballs in "${DCL_SDK_TARBALLS:-$work/tarballs}/$1" "$work/tarballs/$1"; do
        missing=
        for package in ecs sdk react-ecs js-runtime; do
            [ -f "$tarballs/dcl-$package-$1.tgz" ] || missing=yes
        done
        [ -n "$missing" ] || return 0
    done
    echo "fetching the SDK $1"
    mkdir -p "$tarballs"
    npm pack "@dcl/ecs@$1" "@dcl/sdk@$1" "@dcl/react-ecs@$1" "@dcl/js-runtime@$1" \
        --pack-destination "$tarballs" >"$work/logs/pack-$1.log" 2>&1 ||
        fail "npm pack of the SDK $1 failed: $work/logs/pack-$1.log"
}

# <install> <version>: `modules` set to the node_modules a scene of that SDK is built with.
# The install's own, where the install is of that version. Otherwise the version's four
# packages unpacked, and beside them a link to each of the install's other packages, its
# sdk-commands and esbuild among them.
modules() {
    installed "$1"
    whole=$work/installs/$1/node_modules
    if [ "$(node -p 'require(process.argv[1]).version' "$whole/@dcl/sdk/package.json")" = "$2" ]; then
        modules=$whole
        return
    fi
    modules=$work/sdk/$2/node_modules
    if [ "$(cat "$modules/.over" 2>/dev/null)" = "$1" ]; then
        return
    fi
    packed "$2"
    rm -rf "$modules"
    mkdir -p "$modules/@dcl"
    for entry in "$whole"/* "$whole"/.bin; do
        linked=$(basename "$entry")
        [ "$linked" = "@dcl" ] || ln -s "$entry" "$modules/$linked"
    done
    for entry in "$whole"/@dcl/*; do
        linked=$(basename "$entry")
        case $linked in
        ecs | sdk | react-ecs | js-runtime) ;;
        *) ln -s "$entry" "$modules/@dcl/$linked" ;;
        esac
    done
    for package in ecs sdk react-ecs js-runtime; do
        mkdir "$modules/@dcl/$package"
        tar -xzf "$tarballs/dcl-$package-$2.tgz" -C "$modules/@dcl/$package" --strip-components 1
    done
    echo "$1" >"$modules/.over"
}

# <flavour> <src>: main.ts of that folder without the cases the flavour leaves out, which are
# named by their modules: the line that imports from each, and the lines of `cases` that name
# what it imported. Then the flavour's patch.
flavoured() {
    left_out=$(awk -F '\t' -v flavour="$1" '$1 == flavour { print $2 }' "$inputs/flavours.tsv")
    [ -n "$left_out" ] || fail "no flavour called $1"
    if [ "$left_out" != - ]; then
        awk -v left_out="$left_out" '
            BEGIN {
                count = split(left_out, modules, " ")
                for (i = 1; i <= count; i++) out[modules[i]] = 1
            }
            # the first reading: the lines that import from those modules, and the names they
            # import (a `.` on either side of the module is its quote)
            NR == FNR {
                if ($0 ~ /^import \{ .* \} from .\.\/cases\/[^\/]*.$/) {
                    module = $0
                    sub(/^.* from .\.\/cases\//, "", module)
                    sub(/.$/, "", module)
                    if (module in out) {
                        imported = $0
                        sub(/^import \{ /, "", imported)
                        sub(/ \} from .*$/, "", imported)
                        count = split(imported, each, ", ")
                        for (i = 1; i <= count; i++) gone[each[i]] = 1
                        dropped[FNR] = 1
                        seen[module] = 1
                    }
                }
                next
            }
            FNR in dropped { next }
            /^const cases/ { inside = 1; print; next }
            inside && /^}/ { inside = 0 }
            inside {
                # an entry is `name,`, `label: name,` or `...name,`
                entry = $0
                sub(/^ */, "", entry)
                sub(/,$/, "", entry)
                sub(/^.*: /, "", entry)
                sub(/^\.\.\./, "", entry)
                if (entry in gone) next
            }
            { print }
            END {
                for (module in out) if (!(module in seen)) {
                    print "main.ts imports no case from ./cases/" module >"/dev/stderr"
                    exit 1
                }
            }
        ' "$guests/scenes/ui-compare/src/main.ts" "$guests/scenes/ui-compare/src/main.ts" >"$2/main.ts" ||
            fail "the flavour $1 could not be made of main.ts"
    fi
    if [ -f "$inputs/$1.patch" ]; then
        patch -s -p1 -d "$2" <"$inputs/$1.patch" || fail "$1.patch does not apply to ui-compare/src"
    fi
}

# <build> <flag, or nothing>: the build's bundle rewritten, with that flag where there is one
rewritten() {
    core=ui-compare-$1.core.js
    if [ -n "$2" ]; then
        core=ui-compare-$1.core-${2#core-}.js
    fi
    "$rewriter" rewrite "$out/ui-compare-$1.prod.js" "$tables" "$library" "$out/$core" ${2:+--$2} \
        >"$work/logs/$core.log" 2>&1 || fail "$core was not rewritten: $work/logs/$core.log"
}

# <build> <sdk> <install> <flavour> <with> <variants>: a line of builds.tsv, built
build() {
    modules "$3" "$2"
    scene=$work/scenes/$1
    rm -rf "$scene"
    mkdir -p "$scene"
    cp -R "$guests/scenes/ui-compare/src" "$scene/src"
    cp "$guests/scenes/ui-compare/scene.json" "$guests/scenes/ui-compare/tsconfig.json" "$scene/"
    printf '{"name":"ui-compare-%s","version":"1.0.0","devDependencies":{"@dcl/js-runtime":"%s","@dcl/sdk":"%s"}}\n' \
        "$1" "$2" "$2" >"$scene/package.json"
    flavoured "$4" "$scene/src"
    if [ "$5" != - ]; then
        [ -d "$inputs/$5" ] || fail "no folder called $5 to lay over the scene"
        cp -R "$inputs/$5/." "$scene/"
    fi
    ln -s "$modules" "$scene/node_modules"
    # The build's exit code is its type checker's, which runs once the bundle is written and
    # which the cases do not pass with every SDK. A bundle is taken where there is one and
    # the bundler found everything the scene imports.
    DCL_DISABLE_ANALYTICS=true CI=true node "$scene/node_modules/@dcl/sdk-commands/dist/index.js" \
        build --production --skip-install --dir "$scene" >"$work/logs/build-$1.log" 2>&1 </dev/null || true
    if [ ! -f "$scene/bin/index.js" ] ||
        grep -a -q 'Could not resolve\|No matching export\|✘' "$work/logs/build-$1.log"; then
        fail "ui-compare-$1 was not bundled (flavour $4): $work/logs/build-$1.log"
    fi
    cp "$scene/bin/index.js" "$out/ui-compare-$1.prod.js"
    rewritten "$1" ""
    if [ "$6" != - ]; then
        for flag in $6; do
            rewritten "$1" "$flag"
        done
    fi
    echo "built ui-compare-$1 (sdk $2, $4)"
}

# the builds of builds.tsv: those named, or all of them where none is named and there is no list
built=
while IFS='	' read -r name sdk install flavour with variants <&3; do
    case $name in
    '' | '#'*) continue ;;
    esac
    if [ -n "$names" ]; then
        case " $names " in
        *" $name "*) ;;
        *) continue ;;
        esac
    elif [ -n "$list" ]; then
        continue
    fi
    build "$name" "$sdk" "$install" "$flavour" "$with" "$variants"
    built="$built $name"
done 3<"$inputs/builds.tsv"
for name in $names; do
    case " $built " in
    *" $name "*) ;;
    *) fail "builds.tsv has no build called $name" ;;
    esac
done

# the releases of a list
if [ -n "$list" ]; then
    while IFS='	' read -r release flavour rest <&3; do
        case $release in
        '' | '#'*) continue ;;
        esac
        build "rel-$release" "$release" "$base" "$flavour" - -
    done 3<"$list"
fi
