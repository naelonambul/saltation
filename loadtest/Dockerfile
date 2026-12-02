# syntax=docker/dockerfile:1
FROM rust:1.99.1-bookworm AS build
ARG CARGO_BUILD_JOBS=1
RUN apt-get update && apt-get install -y --no-install-recommends cmake && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src src
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo build --release --locked \
    && install -m 0755 target/release/saltation-loadtest /usr/local/bin/saltation-loadtest

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tzdata && rm -rf /var/lib/apt/lists/*
COPY --from=build /usr/local/bin/saltation-loadtest /usr/local/bin/saltation-loadtest
USER 10001:10001
ENTRYPOINT ["saltation-loadtest"]
