# `catalyst-scene-insights`, the creator read API over the scene telemetry store
# (services/catalyst/scene-insights, docs/adr/2026-11-29-scene-insights-server.md). A member of
# the catalyst workspace built apart from `catalyst`, which never links it: it takes catalyst's
# workspace source and vendored crates, and compiles only its own dependencies.
{ pkgs, craneLib, catalyst }:
let
  common = catalyst.workspace // {
    pname = "catalyst-scene-insights";
    strictDeps = true;
    doCheck = false;
    cargoExtraArgs = "--locked -p catalyst-scene-insights --bin catalyst-scene-insights";
    # cmake and clang for aws-lc-sys (the rustls provider).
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
  meta.mainProgram = "catalyst-scene-insights";
})
