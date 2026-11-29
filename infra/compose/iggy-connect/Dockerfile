FROM rust:1.98.0-slim-trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates cmake g++ git libhwloc-dev libudev-dev pkg-config protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src/iggy
RUN git clone --depth 1 --branch server-0.9.0 https://github.com/apache/iggy.git .
RUN cargo build --release --locked --bin iggy-connectors \
    && cargo build --release --locked -p iggy_connector_iceberg_sink --lib

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libhwloc15 libudev1 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/iggy/target/release/iggy-connectors /usr/local/bin/iggy-connectors
COPY --from=build /src/iggy/target/release/libiggy_connector_iceberg_sink.so /usr/local/lib/iggy/libiggy_connector_iceberg_sink.so
ENTRYPOINT ["/usr/local/bin/iggy-connectors"]
