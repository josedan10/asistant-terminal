# The relay as a small image: build with the pinned toolchain, run on a distroless base (no shell,
# no package manager) as a non-root user. Build from the repository root:
#   fly deploy . --config deploy/relay/fly.toml --dockerfile deploy/relay/Dockerfile
# Base images are pinned by digest; bump them on purpose, like any dependency.

FROM rust:1.100-slim-bookworm@sha256:e7e97f5b70b6b2ddad4aa07a235d2cf56863618ea254483aebf9e93fbac6f3bc AS build
WORKDIR /src
COPY . .
# --locked: build exactly what Cargo.lock says.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p rook-relay \
    && cp target/release/rook-relay /rook-relay

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
COPY --from=build /rook-relay /usr/local/bin/rook-relay
USER nonroot
EXPOSE 8080
# The platform terminates TLS; the relay speaks plain WebSocket behind it.
# The signing keys come from ROOK_RELAY_JWKS_URL (set in fly.toml), so there is no key file to ship.
ENV ROOK_RELAY_BIND=0.0.0.0:8080
ENTRYPOINT ["/usr/local/bin/rook-relay"]
