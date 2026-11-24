#!/usr/bin/env sh
# Build the interpreter guest to built/js_guest.wasm.
#
# The guest is built over a copy of `rquickjs-sys` with the patches in `js-guest/quickjs-*.patch`
# applied, for three faults in QuickJS that scenes meet:
#  - `Map` puts every small-integer key in the same one or two buckets, and scenes key their
#    maps by entity number (`quickjs-map-hash.patch`);
#  - `continue` in a `for (let ...; ...; ...)` loop leaves closures made earlier in the body
#    sharing the loop's variable (`quickjs-for-continue.patch`);
#  - `Date` reads local time as UTC, whatever the user's time zone: the libc shim for wasm
#    has no zones. It now asks the guest, which asks the host, and a local time is turned to
#    UTC as the specification has it on the days a zone changes its clocks
#    (`quickjs-time-zone.patch`).
# with one addition, which changes nothing QuickJS does: three functions that tell whether
# an object's own fields are what they were, from how the interpreter keeps them
# (`quickjs-plain-fields.patch`, for `src/copies.rs`), and ten that read and write an
# object's fields, and a list's entries, by where the interpreter keeps them, and tell
# whether two objects were made alike (`quickjs-plain-places.patch`, for `src/places.rs`),
# and with `JSON.stringify` made quicker where it has no replacer and no gap, writing what it
# wrote before: ordinary objects and arrays from how the interpreter keeps them, and a number
# of few digits by the guest (`quickjs-json-plain.patch`, which calls `src/number.rs`). An
# SDK 6 scene writes every component every frame to see whether it changed.
# So is `Array.prototype.fill`, leaving what it left before: the entries an array holds are
# set in place, and so are those of an array that keeps them as properties, having been
# written past its end, where every one of the range is there
# (`quickjs-fill-in-place.patch`). A scene's physics library clears such a list of a hundred
# thousand numbers with it on every step.
# And so is deleting an array's last entry, which leaves the array as it left it but still
# keeping its entries in a row: `splice` deletes from the last entry down, and an array that
# had an entry spliced out of it kept every entry as a property from then on, each read of
# one a lookup (`quickjs-trim-last.patch`). A physics library splices a body out of its
# world's list, and goes over that list many times a step.
# And with one setting, which changes nothing QuickJS does until it is set: how many calls and
# jumps of a script go by between two calls of the interrupt handler
# (`quickjs-interrupt-period.patch`, for `src/profile.rs`).
# The copy is made under `js-guest/target`, again whenever the patches change.
#
# `rquickjs-sys` builds QuickJS for wasm32 against a libc it carries, so all it needs is a C
# compiler that targets wasm32. Apple's clang does not; Homebrew's `llvm` does.
set -eu
cd "$(dirname "$0")/js-guest"

version=0.14.0
checksum=cee271d0eeba64f0915b846cb7ae02e16faf3dfdffdca91731101d9d30fe3423
patched=target/patched-rquickjs-sys
patches=$(cat quickjs-*.patch | shasum -a 256)
if [ "$(cat "$patched/.patches" 2>/dev/null)" != "$patches" ]; then
    rm -rf "$patched" "target/rquickjs-sys-$version"
    mkdir -p target
    curl -sSfL "https://static.crates.io/crates/rquickjs-sys/rquickjs-sys-$version.crate" -o target/rquickjs-sys.crate
    echo "$checksum  target/rquickjs-sys.crate" | shasum -a 256 -c -
    tar -xzf target/rquickjs-sys.crate -C target
    mv "target/rquickjs-sys-$version" "$patched"
    for patch in quickjs-*.patch; do
        patch -p1 -d "$patched" <"$patch"
    done
    echo "$patches" >"$patched/.patches"
fi

export CC_wasm32_unknown_unknown="${CC_wasm32_unknown_unknown:-/opt/homebrew/opt/llvm/bin/clang}"
export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-/opt/homebrew/opt/llvm/bin/llvm-ar}"
cargo build --release --target wasm32-unknown-unknown "$@"
# JS_GUEST_OUT names the file for another build (`js_guest_names.wasm` for one that keeps its
# names: `--config 'profile.release.strip=false'`).
out="${JS_GUEST_OUT:-js_guest.wasm}"
mkdir -p ../built
cp target/wasm32-unknown-unknown/release/js_guest.wasm "../built/$out"
echo "built built/$out"
