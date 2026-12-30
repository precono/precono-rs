# syntax=docker/dockerfile:1

FROM rust:slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY precono-schema ./precono-schema
RUN cargo build --release --locked --bin preconod

FROM debian:bookworm-slim
LABEL org.opencontainers.image.source="https://github.com/precono/precono-rs"
LABEL org.opencontainers.image.description="Precono local stream aggregator (preconod)"
LABEL org.opencontainers.image.licenses="MIT"
RUN useradd --system --uid 10001 --no-create-home precono
COPY --from=build /src/target/release/preconod /usr/local/bin/preconod
USER precono
ENTRYPOINT ["preconod"]
