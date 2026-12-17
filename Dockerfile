# ---- Stage 1: Build backend ----
ARG RUST_IMAGE=docker.io/library/rust:1.100-bookworm
ARG NODE_IMAGE=docker.io/library/node:22-alpine
ARG RUNTIME_IMAGE=docker.io/library/debian:bookworm-slim

FROM ${RUST_IMAGE} AS backend-builder

RUN mkdir -p $CARGO_HOME && printf '[source.crates-io]\n\
replace-with = "mirror"\n\
\n\
[source.mirror]\n\
registry = "sparse+https://mirrors.tuna.tsinghua.edu.cn/crates.io-index/"\n\
\n\
[registries.mirror]\n\
index = "sparse+https://mirrors.tuna.tsinghua.edu.cn/crates.io-index/"\n' > $CARGO_HOME/config.toml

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
ARG NPM_REGISTRY=https://registry.npmjs.org/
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

WORKDIR /app

RUN set -eux; \
    rm -f /etc/apt/sources.list.d/debian.sources; \
    cat > /etc/apt/sources.list <<'EOF'
deb http://mirrors.tuna.tsinghua.edu.cn/debian/ bookworm main contrib non-free non-free-firmware
deb http://mirrors.tuna.tsinghua.edu.cn/debian/ bookworm-updates main contrib non-free non-free-firmware
deb http://mirrors.tuna.tsinghua.edu.cn/debian/ bookworm-backports main contrib non-free non-free-firmware
deb http://security.debian.org/debian-security bookworm-security main contrib non-free non-free-firmware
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
