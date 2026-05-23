# ---- Stage 1: Build backend ----
ARG RUST_IMAGE=docker.io/library/rust:1.88-bookworm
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

WORKDIR /app

# Cache dependencies
COPY Cargo.toml Cargo.lock ./
COPY server/Cargo.toml server/Cargo.toml
COPY server/migrations server/migrations
RUN mkdir -p server/src && echo "fn main(){}" > server/src/main.rs \
    && cargo build --release -p elab-server && rm -rf server/src

# Build actual binary
COPY server/src server/src
COPY server/migrations server/migrations
RUN touch server/src/main.rs && cargo build --release -p elab-server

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

COPY --from=backend-builder /app/target/release/elab-server .
COPY --from=frontend-builder /app/web/dist ./web/dist
COPY docker/entrypoint.sh /usr/local/bin/entrypoint.sh

RUN mkdir -p /app/data
RUN chmod +x /usr/local/bin/entrypoint.sh

ENV APP_HOST=0.0.0.0
ENV APP_PORT=8080
ENV DATABASE_URL=sqlite:/app/data/app.db?mode=rwc
ENV UPLOAD_DIR=/app/data/uploads
ENV COVER_DIR=/app/data/covers

EXPOSE 8080

VOLUME ["/app/data"]

ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
CMD ["./elab-server"]
