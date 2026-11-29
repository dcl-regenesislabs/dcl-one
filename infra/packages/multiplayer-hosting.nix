# `catalyst-multiplayer-hosting`, the scene pod controller and mint endpoint
# (services/catalyst/multiplayer-hosting, docs/adr/2026-11-28-multiplayer-hosting-pod-per-scene.md).
# A member of the catalyst workspace built apart from `catalyst`, which never links it: it takes
# catalyst's workspace source and vendored crates, and compiles only its own dependencies.
{ pkgs, craneLib, catalyst }:
let
  common = catalyst.workspace // {
    pname = "catalyst-multiplayer-hosting";
    strictDeps = true;
    doCheck = false;
    cargoExtraArgs = "--locked -p catalyst-multiplayer-hosting --bin catalyst-multiplayer-hosting";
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
  meta.mainProgram = "catalyst-multiplayer-hosting";
})
