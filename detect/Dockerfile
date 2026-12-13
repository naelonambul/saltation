# syntax=docker/dockerfile:1
FROM rust:1.99.1-trixie AS build
ARG CARGO_BUILD_JOBS=1
WORKDIR /src/detect
COPY bank/Cargo.toml bank/Cargo.lock /src/bank/
COPY bank/crates/saltation-ids /src/bank/crates/saltation-ids
COPY contracts/catalogs/analyst-v1.json /src/contracts/catalogs/
COPY detect/Cargo.toml detect/Cargo.lock ./
COPY detect/src src/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --release --locked --bin saltation-detect

FROM gcr.io/distroless/cc-debian13 AS runtime-prod
COPY --from=build /src/detect/target/release/saltation-detect /usr/local/bin/saltation-detect
COPY --chown=10001:10001 --chmod=0555 bank/crates/saltation-ids/tests/fixtures/minimal/ /etc/saltation/model/
USER 10001:10001
EXPOSE 3000
ENTRYPOINT ["/usr/local/bin/saltation-detect"]

FROM debian:trixie-slim AS runtime-dev
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && apt-get clean && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/detect/target/release/saltation-detect /usr/local/bin/saltation-detect
COPY --chown=10001:10001 --chmod=0555 bank/crates/saltation-ids/tests/fixtures/minimal/ /etc/saltation/model/
USER 10001:10001
EXPOSE 3000
ENTRYPOINT ["/usr/local/bin/saltation-detect"]
