# `catalyst-multiplayer`, the scene pod controller and mint endpoint
# (services/catalyst/multiplayer, docs/adr/2026-11-28-multiplayer-pod-per-scene.md).
# A member of the catalyst workspace built apart from `catalyst`, which never links it: it takes
# catalyst's workspace source and vendored crates, and compiles only its own dependencies.
{ pkgs, craneLib, catalyst }:
let
  common = catalyst.workspace // {
    pname = "catalyst-multiplayer";
    strictDeps = true;
    doCheck = false;
    cargoExtraArgs = "--locked -p catalyst-multiplayer --bin catalyst-multiplayer";
    nativeBuildInputs = [ pkgs.pkg-config pkgs.cmake pkgs.clang pkgs.protobuf ];
    buildInputs = [ pkgs.openssl ];
    LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
    OPENSSL_NO_VENDOR = "1";
    inherit (catalyst) cargoVendorDir;
  };
  cargoArtifacts = craneLib.buildDepsOnly common;
in craneLib.buildPackage (common // {
  inherit cargoArtifacts;
  passthru = { inherit cargoArtifacts; };
  meta.mainProgram = "catalyst-multiplayer";
})
