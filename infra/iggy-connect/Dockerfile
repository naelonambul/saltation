FROM rust:1.98.0-slim-bookworm AS build

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential ca-certificates cmake git libhwloc-dev libudev-dev \
        pkg-config protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*

RUN git clone --depth 1 --branch server-0.9.0 https://github.com/apache/iggy.git /build/iggy
WORKDIR /build/iggy
COPY patches/iceberg-sink-raw-bronze.patch /build/iceberg-sink-raw-bronze.patch
RUN git apply --check /build/iceberg-sink-raw-bronze.patch \
    && git apply /build/iceberg-sink-raw-bronze.patch
RUN cargo test --locked -p iggy_connector_iceberg_sink --lib
RUN cargo build --release --locked --bin iggy-connectors \
    && cargo build --release --locked -p iggy_connector_iceberg_sink --lib

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libhwloc15 libudev1 \
    && rm -rf /var/lib/apt/lists/*

COPY --from=build /build/iggy/target/release/iggy-connectors /usr/local/bin/iggy-connectors
COPY --from=build /build/iggy/target/release/libiggy_connector_iceberg_sink.so /usr/local/lib/iggy/libiggy_connector_iceberg_sink.so
COPY config.toml /etc/iggy/connectors/config.toml
COPY sinks/iceberg.toml /etc/iggy/connectors/sinks/iceberg.toml
ENV IGGY_CONNECTORS_CONFIG_PATH=/etc/iggy/connectors/config.toml

ENTRYPOINT ["/usr/local/bin/iggy-connectors"]
