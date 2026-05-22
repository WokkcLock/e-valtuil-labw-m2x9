# ---- Stage 1: Build backend ----
FROM rust:1.88-bookworm AS backend-builder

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
FROM node:22-alpine AS frontend-builder

WORKDIR /app/web
COPY web/package.json web/package-lock.json ./
RUN npm config set registry https://registry.npmjs.org/ \
    && npm config set replace-registry-host always \
    && npm config set fetch-retries 5 \
    && npm config set fetch-retry-mintimeout 20000 \
    && npm config set fetch-retry-maxtimeout 120000 \
    && npm ci --no-audit
COPY web/ .
RUN npm run build

# ---- Stage 3: Runtime ----
FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y ca-certificates && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY --from=backend-builder /app/target/release/elab-server .
COPY --from=frontend-builder /app/web/dist ./web/dist

RUN mkdir -p /app/data

ENV APP_HOST=0.0.0.0
ENV APP_PORT=8080
ENV DATABASE_URL=sqlite:/app/data/app.db?mode=rwc
ENV UPLOAD_DIR=/app/data/uploads
ENV COVER_DIR=/app/data/covers

EXPOSE 8080

VOLUME ["/app/data"]

CMD ["./elab-server"]
