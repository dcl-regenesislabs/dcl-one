# The scene pod's supervisor sidecar. Build from the repository root:
#   docker build -f services/catalyst/scene-supervisor/Dockerfile --build-arg VCS_REF=<sha> .
# Dockerfile.dockerignore limits the context to the catalyst workspace's manifests and sources.
# The Rust version matches services/catalyst/rust-toolchain.toml (left out of the context, so
# the image's toolchain builds without fetching the wasm targets).
FROM rust:1.99.1-trixie@sha256:8a4e90c7946b74626488b1446f712c0fe0ed1a596cbd3d871684bc9c5433ae07 AS build
WORKDIR /src
COPY . .
RUN cd services/catalyst \
    && CARGO_PROFILE_RELEASE_STRIP=symbols cargo build --locked --release \
        -p catalyst-scene-supervisor --bin catalyst-scene-supervisor \
    && install -D target/release/catalyst-scene-supervisor /out/catalyst-scene-supervisor

# glibc, libgcc and the CA bundle (MINT_URL and the collector may be https); no shell.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:29ee70762214fe8190cea04ef1c0a84a8365879e047ce8f911ae5a5ab2355fa2
ARG VCS_REF
LABEL org.opencontainers.image.title="catalyst-scene-supervisor" \
      org.opencontainers.image.source="https://github.com/decentraland/dcl-one" \
      org.opencontainers.image.revision=$VCS_REF \
      org.opencontainers.image.licenses="AGPL-3.0"
COPY --from=build /out/catalyst-scene-supervisor /usr/local/bin/catalyst-scene-supervisor
# Writes only to SCENE_CONTROL_DIR and the directory of SCENE_ENGINE_STARTS_PATH.
USER 65532:65532
EXPOSE 9090
ENTRYPOINT ["/usr/local/bin/catalyst-scene-supervisor"]
