{ lib, stdenv, fetchurl
  # Must match the exact v8 pin of the workspace that links it; the default is
  # the pin in services/catalyst/Cargo.toml. The names differ from every
  # nixpkgs attribute, so callPackage does not fill them.
, v8Version ? "152.2.0"
, v8Hashes ? {
    x86_64-linux = "sha256-tmg+mvy3f72MssOs9F001SApqyFrMyUiyVF5wS8P7Tw=";
    aarch64-linux = "sha256-xAGWu/GCUy5YP2W32vAZb9uzNU5vrFmzHQU5wg+THz0=";
  }
  # The archive's feature suffix, as the v8 build script names it from the crate's features
  # (prebuilt_features_suffix): "_simdutf" where a dependency turns on v8's `simdutf`.
, v8Features ? ""
}:
let
  archive = fetchurl {
    name = "librusty_v8${v8Features}-${v8Version}.a.gz";
    url = "https://github.com/denoland/rusty_v8/releases/download/v${v8Version}/librusty_v8${v8Features}_release_${stdenv.hostPlatform.rust.rustcTarget}.a.gz";
    hash = v8Hashes.${stdenv.hostPlatform.system};
    meta.sourceProvenance = [ lib.sourceTypes.binaryNativeCode ];
  };
in stdenv.mkDerivation {
  pname = "librusty_v8";
  version = v8Version;
  dontUnpack = true;
  installPhase = ''gzip -dc ${archive} > "$out"'';
}
