# pb-track server image: dashboard + sync receiver (no process scanning).
# Build:  docker build -t pb-track .            (or: docker compose build)
# Run:    see compose.yaml and deploy/proxmox/README.md

ARG RUST_VERSION=1

# ---- build -----------------------------------------------------------------
FROM rust:${RUST_VERSION}-bookworm AS build
WORKDIR /src

# Dependency layer: build against a stub main so the (slow, LTO) dependency
# build is cached until Cargo.toml / Cargo.lock change.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
 && echo 'fn main() {}' > src/main.rs \
 && cargo build --release --locked \
 && rm -rf src target/release/pb-track target/release/deps/pb_track-* target/release/.fingerprint/pb-track-*

# Real sources (the dashboard in web/ is embedded at compile time).
COPY src ./src
COPY web ./web
RUN touch src/main.rs \
 && cargo build --release --locked \
 && install -Dm755 target/release/pb-track /out/pb-track

# ---- runtime ---------------------------------------------------------------
FROM debian:bookworm-slim

ARG PB_TRACK_UID=1000
ARG PB_TRACK_GID=1000

LABEL org.opencontainers.image.title="pb-track" \
      org.opencontainers.image.description="Lightweight Linux playtime tracker: dashboard and sync receiver" \
      org.opencontainers.image.source="https://github.com/APOll079/pb-track" \
      org.opencontainers.image.licenses="MIT"

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --gid "${PB_TRACK_GID}" pb-track \
 && useradd --uid "${PB_TRACK_UID}" --gid "${PB_TRACK_GID}" --home-dir /data \
            --no-create-home --shell /usr/sbin/nologin pb-track \
 && install -d -m 0750 -o pb-track -g pb-track /config /data /cache \
 && install -d -m 0700 -o pb-track -g pb-track /run/pb-track

COPY --from=build /out/pb-track /usr/local/bin/pb-track

ENV XDG_CONFIG_HOME=/config \
    XDG_DATA_HOME=/data \
    XDG_CACHE_HOME=/cache \
    XDG_RUNTIME_DIR=/run/pb-track \
    HOME=/data \
    PB_TRACK_BIND=0.0.0.0 \
    PB_TRACK_SYNC_MODE=receive

USER pb-track
VOLUME ["/config", "/data", "/cache"]
EXPOSE 7842

HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
  CMD ["pb-track", "health"]

CMD ["pb-track", "server"]
