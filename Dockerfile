# syntax=docker/dockerfile:1

FROM rust:1.94-bookworm AS build
WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends cmake clang pkg-config && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock rustfmt.toml ./
COPY crates ./crates
RUN cargo build --release --locked -p overgraph-server -p overgraph-indexer

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
  && useradd --system --uid 10001 --home /var/lib/overgraph --create-home overgraph \
  && mkdir -p /var/lib/overgraph/catalog /var/lib/overgraph/index \
  && chown -R overgraph:overgraph /var/lib/overgraph
COPY --from=build /src/target/release/overgraph-server /usr/local/bin/overgraph-server
COPY --from=build /src/target/release/overgraph-indexer /usr/local/bin/overgraph-indexer
USER overgraph
WORKDIR /var/lib/overgraph
EXPOSE 7687 8080 8081 9090
ENTRYPOINT ["overgraph-server"]
