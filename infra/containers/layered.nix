# What every production image shares: the accounts, the OCI labels and the layered build. The images
# of `packages` (images.nix) and the profile-images image (profile-images.nix) build with it.
{ pkgs, revision }:
let
  inherit (pkgs) lib;
  accounts = pkgs.runCommand "foundation-container-accounts" { } ''
    mkdir -p "$out/etc"
    printf 'root:x:0:0:root:/root:/sbin/nologin\nfoundation:x:1000:1000:Foundation:/data:/sbin/nologin\n' > "$out/etc/passwd"
    printf 'root:x:0:\nfoundation:x:1000:\n' > "$out/etc/group"
    printf 'hosts: files dns\npasswd: files\ngroup: files\n' > "$out/etc/nsswitch.conf"
  '';
  labels = {
    "org.opencontainers.image.source" = "https://github.com/decentraland/dcl-one";
    "org.opencontainers.image.revision" = revision;
    "org.opencontainers.image.licenses" = "AGPL-3.0";
  };
  # `packages`: one package, or a list whose `bin/` directories merge into the image's `/bin`.
  layered = build: name: packages: config: build {
    inherit name;
    tag = "nix";
    contents = lib.toList packages ++ [ pkgs.cacert accounts ];
    # Give each runtime store path its own stable layer, including Sites'
    # production dependencies and docs. Avoid fromImage: dockerTools would
    # include the runtime closure again on top of that base image.
    maxLayers = 120;
    extraCommands = ''mkdir -p tmp data; chmod 1777 tmp'';
    fakeRootCommands = ''chown 1000:1000 data'';
    config = {
      User = "1000:1000";
      WorkingDir = "/data";
      Env = [ "HOME=/data" "SSL_CERT_FILE=/etc/ssl/certs/ca-bundle.crt" ];
      Labels = labels;
    } // config;
  };
in {
  inherit labels;
  # The published archive, and the same layers written to stdout for `docker load`: a pull
  # request's smoke test has no archive to compress, copy back or upload.
  image = layered pkgs.dockerTools.buildLayeredImage;
  stream = layered pkgs.dockerTools.streamLayeredImage;
}
