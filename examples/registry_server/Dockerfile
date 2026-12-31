# Hosted NPMX registry server (examples/registry_server/main.nx).
#
# Build from the repository root (the build needs the whole
# workspace: nexac compiles the server, which uses std::web):
#
#   docker build -f examples/registry_server/Dockerfile -t npmx-registry .
#   docker run -d --name npmx-registry -p 8734:8734 \
#     -e NPMX_REGISTRY_TOKEN=<secret> -v npmx-data:/data npmx-registry
#
# The server is a long-running process with on-disk state, so it
# needs a container host (Fly.io, Railway, Render, a VPS, ...).
# It cannot run on Vercel/serverless: there is no persistent
# listener or writable volume there. See docs/registry-deploy.md.

FROM rust:1-bookworm AS build
RUN apt-get update \
    && apt-get install -y --no-install-recommends clang \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN cargo build --release -p nexa-cli --bin nexac \
    && ./target/release/nexac build --target native \
         -o /registry_server examples/registry_server/main.nx

FROM debian:bookworm-slim
# libssl3: native TLS loads the system OpenSSL at runtime (only
# needed when serving HTTPS directly). curl: the healthcheck.
RUN apt-get update \
    && apt-get install -y --no-install-recommends libssl3 ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home /data npmx \
    && mkdir -p /data \
    && chown npmx:npmx /data
COPY --from=build /registry_server /usr/local/bin/registry_server
USER npmx
ENV PORT=8734 \
    NPMX_REGISTRY_DATA=/data
VOLUME ["/data"]
EXPOSE 8734
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s \
    CMD curl -fsS "http://127.0.0.1:${PORT}/health" || exit 1
# NPMX_REGISTRY_TOKEN must be supplied at run time; without it
# publishing is disabled (503) and only search/download work.
# Optional HTTPS: mount PEM files and set NPMX_REGISTRY_CERT /
# NPMX_REGISTRY_KEY, or terminate TLS at a reverse proxy.
CMD ["/usr/local/bin/registry_server"]
