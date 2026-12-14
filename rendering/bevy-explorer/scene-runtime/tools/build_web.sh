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
node ./react-web/node_modules/esbuild/bin/esbuild ./deploy/web/engine/sandbox_worker.js --bundle --format=esm --log-level=error --outfile=./deploy/web/engine/pkg/sandbox_worker.bundle.js
# the interpreter guest javascript scenes run in, and the rewrite of a scene onto its native
# core with its tables and library: what `just scene-runtime` built for native, put where the
# page fetches it (`just wasm` does the same). The guest has a folder of its own because
# wasm-pack runs wasm-opt over everything in `pkg`.
just _web-scene-runtime
echo "web build done"
