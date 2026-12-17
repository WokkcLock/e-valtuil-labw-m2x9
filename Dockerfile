# ---- 可覆盖的构建参数（--build-arg）：默认全是清华源，国内直接 podman build . 即可；GitHub Actions 构建时传官方源 ----
ARG RUST_IMAGE=docker.io/library/rust:1.100-bookworm
ARG NODE_IMAGE=docker.io/library/node:22-alpine
ARG RUNTIME_IMAGE=docker.io/library/debian:bookworm-slim
ARG CARGO_REGISTRY=sparse+https://mirrors.tuna.tsinghua.edu.cn/crates.io-index/
ARG NPM_REGISTRY=https://registry.npmmirror.com
ARG APT_MIRROR=mirrors.tuna.tsinghua.edu.cn
ARG SECURITY_MIRROR=mirrors.tuna.tsinghua.edu.cn

# ---- Stage 1: Build backend ----
FROM ${RUST_IMAGE} AS backend-builder
# 全局 ARG 要在阶段内重新声明一次才能在这个阶段里用（值继承上面的默认值 / --build-arg）
ARG CARGO_REGISTRY

# 把 crates.io 换成给定源。传的是 crates.io 官方地址（或空）时不写替换：cargo 不允许用 crates.io 替换它自己
RUN mkdir -p $CARGO_HOME && \
    if [ -n "$CARGO_REGISTRY" ] && [ "$CARGO_REGISTRY" != "sparse+https://github.com/rust-lang/crates.io-index/" ]; then \
      printf '[source.crates-io]\nreplace-with = "mirror"\n\n[source.mirror]\nregistry = "%s"\n' "$CARGO_REGISTRY" > $CARGO_HOME/config.toml; \
    fi

WORKDIR /app/server

# Copy workspace manifests & migrations
COPY server/Cargo.toml server/Cargo.lock ./
COPY server/migrations ./migrations
COPY server/crates ./crates

# Build app binary
RUN cargo build --release -p app

# ---- Stage 2: Build frontend ----
FROM ${NODE_IMAGE} AS frontend-builder

WORKDIR /app/web
ARG NPM_REGISTRY
COPY web/package.json web/package-lock.json ./
RUN npm config set registry ${NPM_REGISTRY} \
    && npm config set replace-registry-host always \
    && npm config set fetch-retries 5 \
    && npm config set fetch-retry-mintimeout 20000 \
    && npm config set fetch-retry-maxtimeout 120000 \
    && npm ci --no-audit
COPY web/ .
RUN npm run build

# ---- Stage 3: Runtime ----
FROM ${RUNTIME_IMAGE}
ARG APT_MIRROR
ARG SECURITY_MIRROR

WORKDIR /app

# 镜像自带的 debian.sources 换成传统 sources.list，域名来自 ARG（默认官方源）
RUN set -eux; \
    rm -f /etc/apt/sources.list.d/debian.sources; \
    cat > /etc/apt/sources.list <<EOF
deb http://${APT_MIRROR}/debian/ bookworm main contrib non-free non-free-firmware
deb http://${APT_MIRROR}/debian/ bookworm-updates main contrib non-free non-free-firmware
deb http://${APT_MIRROR}/debian/ bookworm-backports main contrib non-free non-free-firmware
deb http://${SECURITY_MIRROR}/debian-security bookworm-security main contrib non-free non-free-firmware
EOF
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

COPY --from=backend-builder /app/server/target/release/app .
COPY --from=frontend-builder /app/web/dist ./web/dist
COPY server/backend-config.toml ./backend-config.toml
COPY docker/entrypoint.sh /usr/local/bin/entrypoint.sh

RUN mkdir -p /app/runtime-data
RUN chmod +x /usr/local/bin/entrypoint.sh

ENV BACKEND_CONFIG_PATH=/app/backend-config.toml

EXPOSE 8080

VOLUME ["/app/runtime-data"]

ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
CMD ["./app"]
