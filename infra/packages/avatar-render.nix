# The engine's headless avatar renderer, the binary `catalyst profile-images` runs
# (PROFILE_IMAGES_AVATAR_RENDER_BIN), for x86_64 and ARM64 Linux. It is the Nix form of
# apps/bevy-explorer/build-avatar-render.py: the bin's own feature set (media decoding, the scene
# inspector and the social service client; no HUD, no CEF, no LiveKit) in the release profile, and
# the scene sidecar `dcl_deno_ipc`, which the renderer starts from the directory of its own binary.
#
# `bin/avatar_render` is a wrapper that draws with Mesa's software Vulkan driver, lavapipe, through
# the Vulkan loader, so the renderer needs no GPU and no driver on the host. The caller's
# VK_DRIVER_FILES or WGPU_BACKEND wins, so a host with a GPU can name its own driver. lavapipe
# starts one thread per processor the host has unless LP_NUM_THREADS says otherwise, so set it to
# the CPU limit of the container that runs this (infra/containers/README.md).
#
# It vendors the Explorer's crates and patched sources as bevy-explorer.nix does, so evaluating it
# builds those sources: it is in the flake's `legacyPackages`, not in `packages`.
#
# It builds in two layers. `avatar-render.deps` compiles every third-party crate of both builds
# with the workspace's own crates as dummies; its derivation changes only with the manifests, the
# lock file, the patched sources, the in-tree third-party trees and the toolchain, so CI caches it
# by that derivation (.github/workflows/profile-images-images.yml). The renderer then compiles the
# workspace's crates on top of it.
{ pkgs, craneLib }:
let
  inherit (pkgs) lib;
  native = import ./bevy-explorer-native.nix { inherit pkgs; };
  explorer = import ./bevy-explorer.nix { inherit pkgs craneLib; };
  crane = craneLib.overrideScope (_: _: { stdenvSelector = _: native.stdenv; });
  # Mesa names lavapipe's manifest after the processor: lvp_icd.x86_64.json, lvp_icd.aarch64.json.
  lavapipe = "${pkgs.mesa}/share/vulkan/icd.d/lvp_icd.${pkgs.stdenv.hostPlatform.parsed.cpu.name}.json";
  # The root build script asks git for the revision and the local changes.
  git = pkgs.writeShellScriptBin "git" ''
    if [ "$1" = rev-parse ]; then echo 0000000000000000000000000000000000000000; fi
  '';

  # The sidecar, then the renderer: the two resolve features apart, so part of the dependencies
  # compiles once for each, and both layers run both. The JSON messages say which units Cargo
  # reused (jq below).
  json = "--message-format json-render-diagnostics";
  cargoBuild = ''
    cargoWithProfile build --locked ${json} -p dcl_deno_ipc >"$TMPDIR/sidecar.json"
    cargoWithProfile build --locked ${json} --no-default-features --features avatar_render --bin avatar_render >"$TMPDIR/renderer.json"
  '';
  countUnits = ''
    for build in sidecar renderer; do
      jq -rs --arg build "$build" '[.[] | select(.reason == "compiler-artifact")]
        | "\($build): \(map(select(.fresh)) | length) units fresh, \(map(select(.fresh | not)) | length) built"' "$TMPDIR/$build.json"
    done
  '';
  # The packages the renderer layer compiled: with the dependency layer's artifacts, only the
  # workspace's own crates.
  builtPackages = ''
    jq -rs '[.[] | select(.reason == "compiler-artifact" and (.fresh | not)) | .package_id
        | capture("(?<directory>[^/#]+)#((?<name>[^@]+)@)?") | .name // .directory]
      | "built: \(unique | join(" "))"' "$TMPDIR/sidecar.json" "$TMPDIR/renderer.json"
  '';

  # The inputs and the environment are the same in both layers, so a build script that reads
  # either one stays fresh in the second. `preBuild` is the Explorer's: it keeps bindgen's flags
  # and the records of build scripts that name no inputs the same from one layer to the next.
  common = {
    pname = "avatar-render";
    inherit (explorer) version cargoVendorDir postUnpack preBuild;
    strictDeps = true;
    doCheck = false;
    dontUseCmakeConfigure = true;
    # Panic and debug paths in the binaries name the toolchain and the vendored crates; left in,
    # they pull the compiler and every crate's source into the image (4.7 GiB). The hooks rewrite
    # them after the renderer's install.
    nativeBuildInputs = native.tools ++ [
      pkgs.rustPlatform.bindgenHook pkgs.python3 pkgs.jq git pkgs.makeBinaryWrapper
      crane.removeReferencesToRustToolchainHook crane.removeReferencesToVendoredSourcesHook
    ];
    buildInputs = native.libraries;
    CARGO_PROFILE = "release";
    RUSTY_V8_ARCHIVE = "${native.v8}";
  };

  # The source of the Explorer's Bevy layer: the workspace's own crates as dummies, the in-tree
  # third-party trees (rusty_enet, basisu, rpc-rust, bevy_dui) real, and the full lock file.
  deps = crane.buildDepsOnly (common // {
    dummySrc = explorer.bevy.src;
    buildPhaseCargoCommand = ''
      ${cargoBuild}
      ${countUnits}
    '';
    # Its output is one compressed archive of the target directory, which holds no path to strip.
    doNotRemoveReferencesToRustToolchain = true;
    doNotRemoveReferencesToVendorDir = true;
  });

  renderer = crane.mkCargoDerivation (common // {
    inherit (explorer) src;
    cargoArtifacts = deps;
    # The Explorer's vendor directory is only a config.toml that names its two vendor trees
    # (bevy-explorer.nix, vendorDir), so the hook's own pass reaches neither: strip each tree too.
    postInstall = ''
      for tree in $(grep -o '${builtins.storeDir}/[a-z0-9]\{32\}-[^"/]*' "$cargoVendorDir/config.toml" | sort -u); do
        removeReferencesToVendoredSources "$out" "$tree"
      done
    '';
    buildPhaseCargoCommand = ''
      ${cargoBuild}
      ${countUnits}
      ${builtPackages}
    '';
    doInstallCargoArtifacts = false;
    installPhaseCommand = ''
      install -Dm755 -t $out/libexec/avatar-render target/release/avatar_render target/release/dcl_deno_ipc
      test -e ${lavapipe}
      makeWrapper $out/libexec/avatar-render/avatar_render $out/bin/avatar_render \
        --set-default WGPU_BACKEND vulkan \
        --set-default VK_DRIVER_FILES ${lavapipe} \
        --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath [ pkgs.vulkan-loader ]}
    '';
    passthru = { inherit lavapipe deps; };
    meta.mainProgram = "avatar_render";
  });
in renderer
