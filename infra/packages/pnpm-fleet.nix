{
  lib,
  stdenvNoCC,
  fetchurl,
  installShellFiles,
  makeWrapper,
  pnpm_12,
}:
if lib.versionAtLeast pnpm_12.version "12.21.0" then
  pnpm_12
else
  let
    version = "12.21.0";
    releaseArchives = {
      x86_64-linux = {
        name = "linux-x64-musl";
        hash = "sha256-bbzZ6o7Te1rL4nkVmtDtOkrGFPXXrmLVulHTKoWlidc=";
      };
      aarch64-linux = {
        name = "linux-arm64-musl";
        hash = "sha256-T67aqjM7RNlAzl44wiPoKRJK/9vlptP2lKad2XmlqNg=";
      };
      aarch64-darwin = {
        name = "darwin-arm64";
        hash = "sha256-XE1zAY4A3WAlMc5xRiVZT7aTy+EQ5nGd8rBDsK5iqxo=";
      };
    };
    inherit (stdenvNoCC.hostPlatform) system;
    releaseArchive =
      releaseArchives.${system} or (throw "pnpm-fleet: no pinned pnpm ${version} release archive for ${system}");
  in
  stdenvNoCC.mkDerivation {
    pname = "pnpm";
    inherit version;

    src = fetchurl {
      url = "https://github.com/pnpm/pnpm/releases/download/v${version}/pnpm-${releaseArchive.name}.tar.gz";
      inherit (releaseArchive) hash;
    };
    sourceRoot = ".";

    nativeBuildInputs = [
      installShellFiles
      makeWrapper
    ];

    dontConfigure = true;
    dontBuild = true;
    dontStrip = true;
    dontPatchELF = true;
    dontPatchShebangs = true;

    installPhase = ''
      runHook preInstall
      mkdir -p "$out/bin" "$out/libexec/pnpm"
      cp -R pnpm dist "$out/libexec/pnpm/"
      ln -s ../libexec/pnpm/pnpm "$out/bin/pnpm"
      makeWrapper "$out/bin/pnpm" "$out/bin/pnpx" --add-flag dlx
      ln -s pnpm "$out/bin/pn"
      ln -s pnpx "$out/bin/pnx"
      runHook postInstall
    '';

    postInstall = lib.optionalString (stdenvNoCC.buildPlatform.canExecute stdenvNoCC.hostPlatform) ''
      for shell in bash fish zsh; do
        "$out/bin/pnpm" completion "$shell" > "pnpm.$shell"
      done
      installShellCompletion pnpm.{bash,fish,zsh}
    '';

    passthru = {
      inherit (pnpm_12) nodejs-slim;
      majorVersion = lib.versions.major version;
    };

    meta = {
      inherit (pnpm_12.meta) description homepage license;
      changelog = "https://github.com/pnpm/pnpm/releases/tag/v${version}";
      mainProgram = "pnpm";
      platforms = builtins.attrNames releaseArchives;
      sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
    };
  }
