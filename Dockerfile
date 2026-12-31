# syntax=docker/dockerfile:1

FROM rust:slim-bookworm@sha256:caa025454039d15b7ee1b7b546feda744fd691614fb9a9299c92b33459e0d7de AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY precono-schema ./precono-schema
RUN cargo build --release --locked --bin preconod

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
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
