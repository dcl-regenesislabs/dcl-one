#!/bin/bash
# The npm package's generated TypeScript and JavaScript (out-ts, out-js) from public/*.proto.
set -e # stop execution on first non-zero result

rm -rf "$(pwd)/out-ts" || true
rm -rf "$(pwd)/out-js" || true
rm -rf "$(pwd)/out-cs" || true

mkdir -p "$(pwd)/out-ts"
mkdir -p "$(pwd)/out-js"
mkdir -p "$(pwd)/out-cs"

for file in "$(pwd)"/public/*.proto; do
  echo "> Generating $file"
  node_modules/.bin/protoc \
    --plugin=./node_modules/.bin/protoc-gen-dcl_ts_proto \
    --csharp_out="$(pwd)/out-cs" \
    --dcl_ts_proto_opt=esModuleInterop=true,returnObservable=false,outputServices=generic-definitions,fileSuffix=.gen,oneof=unions \
    --dcl_ts_proto_out="$(pwd)/out-ts" \
    -I="$(pwd)/proto" \
    -I="$(pwd)/public" \
    "$file";
done

echo "> Letting the encoders take messages that lack fields"

node scripts/guard-encoders.cjs "$(pwd)/out-ts"

echo "> Compiling TS project"

node_modules/.bin/tsc -p tsconfig.json

rm -rf out-cs || true
