# syntax=docker/dockerfile:1
FROM oraclelinux:9 AS build
ARG RUST_VERSION=1.99.1
ARG CARGO_BUILD_JOBS=1
RUN dnf -y install gcc gcc-c++ make && dnf clean all
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain "$RUST_VERSION"
ENV PATH="/root/.cargo/bin:${PATH}"
WORKDIR /src/detect
COPY bank/Cargo.toml bank/Cargo.lock /src/bank/
COPY bank/crates/saltation-ids /src/bank/crates/saltation-ids
COPY contracts/catalogs/analyst-v1.json /src/contracts/catalogs/
COPY detect/Cargo.toml detect/Cargo.lock ./
COPY detect/src src/
RUN --mount=type=cache,target=/root/.cargo/registry \
    cargo build --release --locked --bin saltation-detect

FROM oraclelinux:9-slim AS runtime
RUN microdnf -y install ca-certificates && microdnf clean all
COPY --from=build /src/detect/target/release/saltation-detect /usr/local/bin/saltation-detect
COPY --chown=10001:10001 --chmod=0555 bank/crates/saltation-ids/tests/fixtures/minimal/ /etc/saltation/model/
USER 10001:10001
EXPOSE 3000
ENTRYPOINT ["/usr/local/bin/saltation-detect"]
