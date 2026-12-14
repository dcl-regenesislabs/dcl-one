{ pkgs, craneLib, revision }:
let
  catalyst = import ./catalyst.nix { inherit pkgs craneLib; };
  cast-bot = import ./cast-bot.nix { inherit pkgs craneLib; };
  message-router = import ./message-router.nix { inherit pkgs catalyst cast-bot; };
  multiplayer = import ./multiplayer.nix { inherit pkgs craneLib catalyst; };
  scene-insights = import ./scene-insights.nix { inherit pkgs craneLib catalyst; };
  scene-cli = import ./scene-cli.nix { inherit pkgs craneLib; inherit (catalyst) vendorGit; };
  playWeb = pkgs.callPackage ./play.nix { };
  sites = pkgs.callPackage ./sites.nix { inherit playWeb; };
  # nginx 1.30.9 (stable), ahead of the flake's nixpkgs pin, which carries 1.30.6.
  nginx = pkgs.nginx.overrideAttrs (_: rec {
    version = "1.30.9";
    src = pkgs.fetchurl {
      url = "https://nginx.org/download/nginx-${version}.tar.gz";
      hash = "sha256-rJ0r3ubaH5jhLu3yV3UEjassoiU6SXn1TwQC6q9BQDk=";
    };
  });
  gateway = pkgs.callPackage ../gateway/package.nix { inherit nginx; };
in {
  inherit catalyst cast-bot message-router multiplayer scene-insights scene-cli sites gateway;
  catalyst-deps = catalyst.cargoArtifacts;
  catalyst-vendor = catalyst.cargoVendorDir;
  sites-app = sites.app;
  sites-deps = sites.pnpmDeps;
  sites-runtime-deps = sites.runtimeDeps;
  sites-toolchain = sites.toolchain;
  image-tools = pkgs.buildEnv {
    name = "foundation-image-tools";
    paths = [ pkgs.skopeo pkgs.jq pkgs.python3 pkgs.curl ];
  };
} // import ./tools.nix { inherit pkgs; }
  // import ../containers/images.nix {
    inherit pkgs catalyst cast-bot message-router multiplayer scene-insights sites gateway nginx revision;
  }
