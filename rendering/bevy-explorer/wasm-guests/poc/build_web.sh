#!/usr/bin/env sh
# Build what the web client needs to run, without starting a dev server: the engine, the scene
# runtime and the sandbox worker bundle. These are the build lines of `just wasm`.
set -eu
cd "$(dirname "$0")/../../source"
export RUSTUP_TOOLCHAIN=nightly-2026-04-15

if [ "${1:-all}" != "scene" ]; then
    wasm-pack build --target web --out-dir ./deploy/web/engine/pkg --no-default-features --features="livekit,social"
    rm -f ./deploy/web/engine/pkg/.gitignore
    WASM_SIZE=$(wc -c <./deploy/web/engine/pkg/webgpu_build_bg.wasm)
    echo "{\"wasmSize\":${WASM_SIZE}}" >./deploy/web/engine/pkg/manifest.json
fi
# `scene` rebuilds only the scene runtime and the worker, which is all a change to the guest
# host touches
wasm-pack build crates/dcl_scene_wasm --target web --out-dir ../../deploy/web/engine/pkg-scene --no-default-features
rm -f ./deploy/web/engine/pkg-scene/.gitignore
npx --yes esbuild@0.28.1 ./deploy/web/engine/sandbox_worker.js --bundle --format=esm --log-level=error --outfile=./deploy/web/engine/pkg/sandbox_worker.bundle.js
# the interpreter guest, when it has been built: `?sceneInterpreter` runs javascript scenes in it.
# It has a folder of its own because wasm-pack runs wasm-opt over everything in `pkg`.
if [ -f ../wasm-guests/poc/js_guest.wasm ]; then
    mkdir -p ./deploy/web/engine/pkg-guest
    cp ../wasm-guests/poc/js_guest.wasm ./deploy/web/engine/pkg-guest/js_guest.wasm
fi
# the rewrite of a scene onto the guest's native core, when there are tables and a library to
# give it (the two the native engine is given): `?sceneInterpreter&sceneRewrite` rewrites a
# javascript scene before the guest runs it
if [ -n "${DCL_SCENE_TABLES:-}" ] && [ -n "${DCL_SCENE_LIBRARY:-}" ]; then
    cargo build --manifest-path ../wasm-guests/scene-preprocess/Cargo.toml --release
    # from its own folder: built from here it would take the engine's wasm flags (threads, a
    # memory handed in), and the worker gives the converter nothing to import
    (cd ../wasm-guests/scene-preprocess && cargo build --release --lib --target wasm32-unknown-unknown)
    mkdir -p ./deploy/web/engine/pkg-rewrite
    cp ../wasm-guests/scene-preprocess/target/wasm32-unknown-unknown/release/scene_preprocess.wasm ./deploy/web/engine/pkg-rewrite/scene_preprocess.wasm
    ../wasm-guests/scene-preprocess/target/release/scene-preprocess pack "$DCL_SCENE_TABLES" ./deploy/web/engine/pkg-rewrite/tables.txt
    cp "$DCL_SCENE_LIBRARY" ./deploy/web/engine/pkg-rewrite/library.js
fi
echo "web build done"
