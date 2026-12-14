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
# wrote before: ordinary objects and arrays from how the interpreter keeps them, and finite
# numbers formatted by the guest's exact Ryu formatter (`quickjs-json-plain.patch`, which calls
# `src/number.rs` for both `JSON.stringify` and base-10 `Number::toString`). An SDK 6 scene
# writes every component every frame to see whether it changed.
# And with inline float and mixed int/float fast paths in QuickJS's comparison opcodes and
# `OP_add_loc` (`quickjs-float-cmp.patch`), fast string-key property reads/writes/`in`/`hasOwnProperty`
# with cached non-atom string hashes, read-only atom lookups, and stack-copied small ropes
# (`quickjs-atom-fast.patch`),
# and a per-size-class LIFO free cache on QuickJS's small-block arena allocator that flushes on
# allocation pressure (`quickjs-arena-fast-free.patch`).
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
# And so are `split` and `replace` with a RegExp that is as it was made, answering what they
# answered: `split` searches with the regexp's own program, where it compiled a sticky copy for
# each call and ran it at every index, and `replace` reads the flags from that program, where
# it called the `flags` getter (`quickjs-regexp-plain.patch`). A scene tidies a name with
# both, for many entities on every tick.
# And with one setting, which changes nothing QuickJS does until it is set: how many calls and
# jumps of a script go by between two calls of the interrupt handler
# (`quickjs-interrupt-period.patch`, for `src/profile.rs`).
# And with runtime hooks for the bytecode-to-wasm micro-JIT (`quickjs-wasm-jit.patch`, for
# `src/jit.rs`): monotonic shape IDs, prototype invalidation epoch, inline-cache helpers, and
# hot-function dispatch with OSR fallback back to `JS_CallInternal`.
# The copy is made under `js-guest/target`, again whenever the patches change.
#
# `rquickjs-sys` builds QuickJS for wasm32 against a libc it carries, so all it needs is a C
# compiler that targets wasm32, and `llvm-ar`. Apple's clang does not; Homebrew's `llvm` and
# the flake's unwrapped clang do.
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

# CC_wasm32_unknown_unknown and AR_wasm32_unknown_unknown name the compiler and archiver (the
# flake's `explorer` and `wasm` shells set them); unset, Homebrew's `llvm` where it is installed,
# else `clang` and `llvm-ar` on PATH.
llvm=
if [ -z "${CC_wasm32_unknown_unknown:-}" ] && command -v brew >/dev/null 2>&1; then
    llvm="$(brew --prefix llvm 2>/dev/null)/bin/"
    [ -x "${llvm}clang" ] || llvm=
fi
export CC_wasm32_unknown_unknown="${CC_wasm32_unknown_unknown:-${llvm}clang}"
export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-${llvm}llvm-ar}"
for tool in "$CC_wasm32_unknown_unknown" "$AR_wasm32_unknown_unknown"; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "$tool not found: install an LLVM whose clang targets wasm32 (on macOS, brew install llvm)," >&2
        echo "or set CC_wasm32_unknown_unknown and AR_wasm32_unknown_unknown to its clang and llvm-ar" >&2
        exit 1
    fi
done
cargo build --release --target wasm32-unknown-unknown "$@"
# JS_GUEST_OUT names the file for another build (`js_guest_names.wasm` for one that keeps its
# names: `--config 'profile.release.strip=false'`).
out="${JS_GUEST_OUT:-js_guest.wasm}"
mkdir -p ../built
cp target/wasm32-unknown-unknown/release/js_guest.wasm "../built/$out"
echo "built built/$out"
