#!/bin/sh
# 更新 elab-app 到最新镜像：拉取 → 停服 → 备份 app.db → 启动 → 健康检查 → 清理旧镜像。以 root 运行。
# 用法：/opt/novel/app/update.sh            （拉 :latest）
#       IMAGE=ghcr.io/wokkclock/e-valtuil-labw-m2x9/app:0.1.1 /opt/novel/app/update.sh
set -eu

IMAGE="${IMAGE:-ghcr.io/wokkclock/e-valtuil-labw-m2x9/app:latest}"
APP_DIR=/opt/novel/app
DATA_DIR="$APP_DIR/runtime-data"
HEALTH=http://127.0.0.1:8080/api/v1/health

as_novel() {
  cd /opt/novel && runuser -u novel -- env XDG_RUNTIME_DIR=/run/user/999 HOME=/opt/novel "$@"
}

echo "==> pull $IMAGE"
as_novel podman pull "$IMAGE"

echo "==> stop"
systemctl stop elab-app

if [ -f "$DATA_DIR/app.db" ]; then
  mkdir -p "$DATA_DIR/backups"
  cp "$DATA_DIR/app.db" "$DATA_DIR/backups/app-$(date +%Y%m%d-%H%M%S).db"
  # 只保留最近 5 份
  ls -1t "$DATA_DIR/backups"/app-*.db 2>/dev/null | tail -n +6 | xargs -r rm -f
fi

echo "==> start"
systemctl start elab-app

echo -n "==> health"
for _ in $(seq 1 30); do
  if curl -fsS "$HEALTH" >/dev/null 2>&1; then
    echo " ok"
    break
  fi
  echo -n .
  sleep 1
done
curl -fsS "$HEALTH" >/dev/null || { echo " FAILED"; journalctl -u elab-app -n 50 --no-pager; exit 1; }
echo

as_novel podman image prune -f >/dev/null
echo "==> done: $(systemctl is-active elab-app)"
