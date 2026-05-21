#!/usr/bin/env bash
set -euo pipefail

# Configuration
REMOTE_HOST="${1:?Usage: $0 <user@host>}"
APP_DIR="/opt/novel/app"
DATA_DIR="/opt/novel/data"
BINARY_NAME="elab-server"

echo "=== Building backend ==="
cd server
SESSION_SECRET=build cargo build --release
cd ..

echo "=== Building frontend ==="
cd web
npm ci
npm run build
cd ..

echo "=== Deploying to ${REMOTE_HOST} ==="
# Create directories
ssh "${REMOTE_HOST}" "sudo mkdir -p ${APP_DIR} ${DATA_DIR} ${DATA_DIR}/uploads ${DATA_DIR}/covers"
ssh "${REMOTE_HOST}" "sudo chown -R novel:novel ${APP_DIR} ${DATA_DIR} 2>/dev/null || true"

# Upload binary
scp "server/target/release/${BINARY_NAME}" "${REMOTE_HOST}:${APP_DIR}/${BINARY_NAME}"

# Upload static files
ssh "${REMOTE_HOST}" "rm -rf ${APP_DIR}/web"
scp -r web/dist "${REMOTE_HOST}:${APP_DIR}/web/dist"

# Upload .env if not exists
ssh "${REMOTE_HOST}" "test -f ${APP_DIR}/.env || echo '# Configure your .env file here' > ${APP_DIR}/.env"

# Upload systemd service
scp "deploy/novel-server.service" "${REMOTE_HOST}:/tmp/novel-server.service"
ssh "${REMOTE_HOST}" "sudo mv /tmp/novel-server.service /etc/systemd/system/ && sudo systemctl daemon-reload"

echo "=== Restarting service ==="
ssh "${REMOTE_HOST}" "sudo systemctl restart novel-server"
ssh "${REMOTE_HOST}" "sudo systemctl enable novel-server"

echo "=== Done! Check status: ==="
ssh "${REMOTE_HOST}" "sudo systemctl status novel-server --no-pager"
