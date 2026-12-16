# 部署指南：本机构建镜像 → VPS compose 运行

> 面向「开发机（Windows + Docker Desktop）构建并导出镜像，VPS（x86_64 Linux，只装了 Docker 或 Podman）载入运行」的部署路线。HTTPS 由 Caddy 作为第二个 compose 服务终止并自动申请证书。
>
> 根目录的 `docker-compose.yml` 带构建段，只用于本机构建与本地运行；VPS 用 `deploy/compose.yml`。

---

## 架构概览

镜像 `elab-rs/app` 是单个进程：Rust 后端（API + 翻译 worker）同时托管前端 SPA 静态文件，数据落在容器内 `/app/runtime-data`（SQLite、上传的 EPUB、封面）。VPS 上由 `deploy/compose.yml` 启动两个服务：`caddy` 监听 80/443 自动 HTTPS，反代到 `app:8080`；`app` 不对宿主机发布端口，只以 `.env` 指定的 UID/GID 运行。

```
浏览器 ──https──▶ caddy (caddy:2-alpine, 80 / 443)
                    │  reverse_proxy app:8080
                    ▼
                app (elab-rs/app, 容器内 8080, 用户 ${LOCAL_UID}:${LOCAL_GID})
                    ├─ /app/backend-config.toml  ← ./backend-config.toml (ro)
                    └─ /app/runtime-data        ← ./runtime-data/  (app.db / uploads / covers)
```

| VPS 路径（/opt/elab/） | 作用 |
|---|---|
| `compose.yml` | 编排定义（来自 `deploy/compose.yml`） |
| `Caddyfile` | 站点与反代配置（来自 `deploy/Caddyfile`） |
| `backend-config.toml` | 后端运行配置（来自 `deploy/backend-config.production.toml`） |
| `.env` | compose 变量：`DOMAIN`、`BOOTSTRAP_*`、`LOCAL_UID/GID`、`IMAGE_TAG` |
| `runtime-data/` | **唯一需要备份的目录**：`app.db`、`uploads/`、`covers/` |
| 命名卷 `caddy_data` / `caddy_config` | Caddy 的证书与状态 |

---

## 前置条件

**本机（构建）**
- Docker Desktop 正在运行（`docker info` 成功）。
- 仓库完整 clone（`web/`、`server/`、`Dockerfile` 齐全）。

**VPS（运行）**
- x86_64 Linux，已安装 Docker（含 compose 插件）或 Podman + podman-compose。
- 80 / 443 空闲且防火墙 / 安全组放行（Caddy 申请证书要用）。
- 域名的 A 记录已指向 VPS。

---

## 本机构建与导出

```bash
cd elabw-rs                     # 仓库根目录
docker compose build            # 三阶段：Rust 编译 → Node 前端 → Debian 运行时
docker save elab-rs/app:latest | gzip > elab-app.tar.gz   # 导出，压缩后约 60–80 MB
scp elab-app.tar.gz deploy/compose.yml deploy/Caddyfile \
    deploy/backend-config.production.toml deploy/.env.example user@vps:/tmp/
```

- `server/target`（十几 GB）被 `.dockerignore` 的 `**/target/` 排除在构建上下文之外，不会发给 Docker daemon。
- 用自定义 tag 构建时（`IMAGE_TAG=v1 docker compose build`），`docker save` 的 tag 与 VPS `.env` 里的 `IMAGE_TAG` 要一致。

---

## VPS 部署步骤

```bash
# 1. 安装 Docker（已有 Docker / Podman 则跳过）
curl -fsSL https://get.docker.com | sh

# 2. 载入镜像
docker load -i /tmp/elab-app.tar.gz

# 3. 目录布局
sudo mkdir -p /opt/elab && cd /opt/elab
cp /tmp/compose.yml /tmp/Caddyfile .
cp /tmp/backend-config.production.toml backend-config.toml
cp /tmp/.env.example .env
```

编辑 `backend-config.toml`：把 `app_base_url` 改成站点的真实 https 源（如 `https://novel.example.com`）。其余默认值已按生产设置：`log_level = "info"`、`app_cors_allow_any = false`、`session_cookie_secure = true`、`auth_registration_enabled = false`。

编辑 `.env`：填 `DOMAIN`；首次部署再填 `BOOTSTRAP_DEFAULT_EMAIL` / `BOOTSTRAP_DEFAULT_PASSWORD`（首个账户，见下文）。

```bash
# 4. 数据目录：必须归容器运行用户所有
mkdir -p runtime-data
chown -R $(id -u):$(id -g) runtime-data

# 5. 启动并观察日志
docker compose up -d
docker compose logs -f app
```

日志出现 `server listening on 0.0.0.0:8080` 后，打开 `https://<DOMAIN>` 用 bootstrap 账户登录。

> 以 root 身份执行以上命令时，`.env` 的 `LOCAL_UID`/`LOCAL_GID` 保持默认 1000，并执行 `chown -R 1000:1000 runtime-data`。

---

## 账户

- **首个账户即管理员**。容器首次启动时，entrypoint 用 `BOOTSTRAP_DEFAULT_EMAIL` / `BOOTSTRAP_DEFAULT_PASSWORD` 执行 `admin user create --admin`；库里已有账户则跳过（日志出现 `already registered`）。
- 之后的管理员 / 普通账户由管理员在网页「设置 → 账户管理」创建。
- 自助注册默认关闭（`auth_registration_enabled = false`），它依赖 SMTP 验证码，生产配置不配 SMTP。
- 建好首个账户后从 `.env` 删掉 `BOOTSTRAP_*`（留着也不会重复创建）。

---

## 更新版本

```bash
# 本机
docker compose build
docker save elab-rs/app:latest | gzip > elab-app.tar.gz
scp elab-app.tar.gz user@vps:/tmp/
# VPS
cd /opt/elab
docker load -i /tmp/elab-app.tar.gz
docker compose up -d
```

- 镜像只替换程序，`runtime-data/` 与 `backend-config.toml` 不受影响。
- 数据库迁移在服务启动时自动执行，无需手动操作。注意 `20261216000003` 迁移把译文改为按流水线存储，**不回填旧译文**：升级前已翻好的章节需要重新翻译。

---

## 备份与恢复

```bash
cd /opt/elab
docker compose stop app                       # 避免备份时写入
tar czf elab-runtime-$(date +%F).tar.gz runtime-data/
docker compose start app
```

恢复：把备份解压覆盖到 `/opt/elab/runtime-data/`（保持属主与 `LOCAL_UID/GID` 一致），然后 `docker compose up -d`。Caddy 证书在命名卷 `caddy_data` 中，丢了会自动重新申请，无需备份。

---

## 迁移开发数据（可选）

本机 `server/runtime-data/` 与 VPS 的 `runtime-data/` 结构完全一致，可直接搬：

```bash
scp -r server/runtime-data user@vps:/opt/elab/
ssh user@vps 'chown -R $(id -u):$(id -g) /opt/elab/runtime-data'
```

> 搬过去后库里已有账户，`BOOTSTRAP_*` 会被跳过；账户沿用本机的密码。

---

## 没有域名的变体

只能 HTTP 直连时：删掉 `compose.yml` 里的 `caddy` 服务与顶层 `volumes:` 段，给 `app` 加 `ports:` - `"8080:8080"`，并把 `backend-config.toml` 的 `session_cookie_secure` 改为 `false`、`app_base_url` 改为 `http://<VPS_IP>:8080`。此时 Cookie 明文传输，只适合内网或临时使用。

---

## 常见问题

**Podman：绑定 80/443 失败**
rootless Podman 默认不能绑定 1024 以下端口：用 root 运行，或放开限制 `sudo sysctl net.ipv4.ip_unprivileged_port_start=80`。启动命令用 `podman-compose -f compose.yml up -d`。

**Podman rootless：容器写 runtime-data 报 permission denied**
rootless Podman 里容器 uid 1000 是映射后的子 uid，不是宿主机用户。把 `.env` 的 `LOCAL_UID`/`LOCAL_GID` 设为 `0`（容器内 root 即宿主机用户），或改用 `podman run --userns=keep-id`。

**Docker：`Permission denied` 写 runtime-data**
`runtime-data/` 的属主与 `LOCAL_UID`/`LOCAL_GID` 不一致：`chown -R $(id -u):$(id -g) runtime-data`（root 部署用 1000:1000）。

**容器启动即退出：`BOOTSTRAP_DEFAULT_EMAIL and BOOTSTRAP_DEFAULT_PASSWORD must be set together`**
两个变量只设了一个，补齐或都清空。

**看日志**
`docker compose logs -f app`（Caddy 用 `logs -f caddy`）。后端还会把日志按天写到 `runtime-data/logs/`（挂载目录，会持久化）。镜像里 `/app` 属主是 root、容器以普通用户运行，所以 `log_file` 不要改回 `/app/logs`，否则建不了目录会启动失败。
