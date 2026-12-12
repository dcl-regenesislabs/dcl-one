# The profile-images worker's image: `catalyst profile-images` with the engine's avatar renderer
# drawing under Mesa's software Vulkan driver, lavapipe (infra/packages/avatar-render.nix), so it
# runs on a host with no GPU. The APIs image does not carry the renderer: its Mesa, LLVM and engine
# would weigh on every `serve`, `index` and `pulse` container for one process.
#
# Its `catalyst` is the APIs image's, so run both from the same commit: the worker and `serve`
# share the job table and the blob store. The flake keeps it in `legacyPackages`, because
# evaluating the renderer builds the Explorer's patched sources.
{ pkgs, catalyst, avatar-render, revision }:
let
  inherit (pkgs) lib;
  inherit (import ./layered.nix { inherit pkgs revision; }) image stream;
  profileImages = build: build "foundation-profile-images" [ catalyst avatar-render ] {
    # tini is process 1 and reaps what the worker does not wait for: the renderer exits without
    # waiting for its script sidecar, which is then an orphan of process 1, and `catalyst` waits
    # only for the children it started.
    Entrypoint = [ "${pkgs.tini}/bin/tini" "--" "${lib.getExe catalyst}" ];
    Cmd = [ "profile-images" ];
    Env = [
      "HOME=/data" "SSL_CERT_FILE=/etc/ssl/certs/ca-bundle.crt"
      "PROFILE_IMAGES_AVATAR_RENDER_BIN=${lib.getExe avatar-render}"
      # Measured under software Vulkan, one avatar to a run drains a backlog 2.4 to 3.6 times faster
      # than the default runs of eight (docs/adr/2026-12-01-profile-image-worker.md).
      "PROFILE_IMAGES_RENDER_BATCH=1"
      # `serve`'s blob store, on the volume `serve` mounts at /data (images.nix). A deployment that
      # moves a tree with `STORAGE_CONTENT_DIR` or another `STORAGE_*_DIR` sets the same values here.
      "STORAGE_ROOT_FOLDER=/data/content"
      # The renderer's scratch and the wearables it downloads, under the worker's own /tmp: nothing
      # there outlives the container or is read by `serve`.
      "PROFILE_IMAGES_CACHE_DIR=/tmp/profile-images"
      # HOME is `serve`'s volume, and Mesa's shader cache defaults to a folder under HOME.
      "MESA_SHADER_CACHE_DIR=/tmp/mesa-shader-cache"
      "COMMIT_HASH=${revision}"
    ];
  };
in {
  image-profile-images = profileImages image;
  image-profile-images-stream = profileImages stream;
}
