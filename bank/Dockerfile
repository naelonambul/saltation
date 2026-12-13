# syntax=docker/dockerfile:1
# The `oracledb` driver is pure Rust and needs no Oracle client.

FROM rust:1.99.1-trixie AS dev
ENV ORA_SDTZ=+09:00
RUN apt-get update && apt-get install -y --no-install-recommends lld \
    && apt-get clean && rm -rf /var/lib/apt/lists/*
RUN rustup component add rustfmt clippy
# Keep the registry mount used by ci-rust.sh and it-oracle.sh.
ENV CARGO_HOME=/root/.cargo CARGO_TARGET_DIR=/target
WORKDIR /src

FROM dev AS build
ARG CARGO_BUILD_JOBS=1
COPY . .
RUN --mount=type=cache,target=/root/.cargo/registry --mount=type=cache,id=saltation-bank-build-guarded-v1,target=/target,sharing=locked \
    cargo metadata --locked --no-deps --format-version 1 > /tmp/workspace.json && \
    members="$(python3 -c 'import json; m=json.load(open("/tmp/workspace.json")); names={p["id"]:p["name"] for p in m["packages"]}; print(*[names[i] for i in m["workspace_members"]])')" && \
    for member in $members; do cargo clean --release --package "$member" --locked || exit 1; done && \
    CARGO_BUILD_JOBS="$CARGO_BUILD_JOBS" cargo build --release --locked -p bank --bin bank && cp /target/release/bank /bank
RUN mkdir -p /runtime-root/var/log/saltation/core

FROM gcr.io/distroless/cc-debian13 AS runtime-prod
ENV ORA_SDTZ=+09:00 \
    GLIBC_TUNABLES=glibc.malloc.arena_max=2:glibc.malloc.mmap_threshold=131072
COPY --from=build /bank /usr/local/bin/bank
COPY --from=build --chown=10001:10001 /runtime-root/var/log/ /var/log/
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/bank"]

FROM debian:trixie-slim AS runtime-dev
ENV ORA_SDTZ=+09:00 \
    GLIBC_TUNABLES=glibc.malloc.arena_max=2:glibc.malloc.mmap_threshold=131072
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl zlib1g \
    && apt-get clean && rm -rf /var/lib/apt/lists/*
COPY --from=build /bank /usr/local/bin/bank
# app.log directory, owned by the runtime user so a fresh named volume inherits it.
RUN mkdir -p /var/log/saltation /var/log/saltation/core && chown -R 10001:10001 /var/log/saltation
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/bank"]
