# Multi-stage: dashboard (Bun + Vite) -> Rust binary -> slim runtime.
# Toolchain pins match rust-toolchain.toml and the CI Bun version;
# bump them together, deliberately. Build: docker build -t 9router-rs .
FROM oven/bun:1.5.0 AS web
WORKDIR /web
COPY web/package.json web/bun.lock ./
RUN bun install --frozen-lockfile
COPY web/ ./
RUN bun run build

FROM rust:1.100.1 AS build
WORKDIR /src
# btls-sys (BoringSSL) needs cmake + clang/libclang at build time.
RUN apt-get update \
 && apt-get install -y --no-install-recommends cmake clang libclang-dev perl make pkg-config \
 && rm -rf /var/lib/apt/lists/*
COPY . .
# web/dist comes from the web stage (.dockerignore keeps the host
# copy out of the context, so this is the only dist in the image).
COPY --from=web /web/dist ./web/dist
RUN cargo build --release --locked && cp target/release/9router-rs /9router-rs

FROM debian:stable-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --create-home router \
 && mkdir -p /home/router/data \
 && chown router:router /home/router/data
COPY --from=build /9router-rs /usr/local/bin/9router-rs
USER router
ENV ROUTER_HOST=0.0.0.0 ROUTER_PORT=20128 ROUTER_DATA_DIR=/home/router/data
EXPOSE 20128
VOLUME ["/home/router/data"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS http://127.0.0.1:20128/health || exit 1
ENTRYPOINT ["9router-rs"]
CMD ["serve"]
