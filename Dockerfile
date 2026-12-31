# syntax=docker/dockerfile:1

FROM rust:slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY precono-schema ./precono-schema
RUN cargo build --release --locked --bin preconod

FROM debian:bookworm-slim
ARG VERSION=dev
ARG REVISION=unknown
LABEL org.opencontainers.image.source="https://github.com/precono/precono-rs"
LABEL org.opencontainers.image.title="preconod"
LABEL org.opencontainers.image.description="Precono local stream aggregator (preconod)"
LABEL org.opencontainers.image.licenses="MIT"
LABEL org.opencontainers.image.version="${VERSION}"
LABEL org.opencontainers.image.revision="${REVISION}"
LABEL org.opencontainers.image.vendor="Ribose"
RUN groupadd --system --gid 10001 precono \
    && useradd --system --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin precono
COPY --from=build /src/target/release/preconod /usr/local/bin/preconod
USER 10001:10001
ENTRYPOINT ["preconod"]
