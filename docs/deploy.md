# 部署指南：GitHub Actions 构建镜像 → VPS（rootless Podman + nginx）

> 路线：代码推到 GitHub，Actions 按根目录 `Dockerfile` 构建镜像并推到 GHCR；VPS 以普通用户 `novel` 用 rootless Podman 拉取运行，只监听 `127.0.0.1:8080`；宿主机 nginx + certbot 负责 HTTPS。开发机只需要 git，不需要 Docker / Podman / WSL。
>
> 开发机有 Podman / Docker 时，也可以本地构建镜像、导出成 tar 直接传到 VPS 载入，不经过 GitHub，见文末附录。

## 架构概览

镜像 `ghcr.io/<owner>/<repo>/app` 是单个进程：Rust 后端（API + 翻译 worker）同时托管前端 SPA。数据全部落在容器内 `/app/runtime-data`，对应 VPS 的 `/opt/novel/app/runtime-data`。

```
开发机 ── git push / 打 tag ──▶ GitHub ── Actions：docker build ──▶ GHCR
                                                                      │ podman pull（用户 novel，rootless）
VPS：nginx（宿主机，80/443，certbot 证书）──▶ 127.0.0.1:8080 ──▶ elab-app 容器
                                                            ├─ /app/backend-config.toml  ← /opt/novel/app/backend-config.toml（只读）
                                                            └─ /app/runtime-data         ← /opt/novel/app/runtime-data/
```

| VPS 路径 | 作用 |
|---|---|
| `/opt/novel/app/backend-config.toml` | 后端运行配置，来自 `deploy/backend-config.production.toml` |
| `/opt/novel/app/elab-app.env` | 容器环境变量：`BOOTSTRAP_DEFAULT_EMAIL` / `BOOTSTRAP_DEFAULT_PASSWORD` |
| `/opt/novel/app/runtime-data/` | **唯一需要备份的目录**：`app.db`、`uploads/`、`covers/`、`logs/`、`backups/` |
| `/opt/novel/app/update.sh` | 更新脚本，来自 `deploy/podman/update.sh` |
| `/opt/novel/.config/containers/` | rootless Podman 配置：`storage.conf`、`auth.json`（GHCR 凭据） |
| `/opt/novel/.local/share/containers/` | 镜像与容器存储 |
| `/etc/systemd/system/elab-app.service` | 服务单元，来自 `deploy/podman/elab-app.service` |
| `/etc/nginx/sites-available/elab.conf` | 站点反代配置，来自 `deploy/nginx/elab.conf`；证书在 `/etc/letsencrypt/`（certbot 自动续期） |

## 前置条件

**GitHub**
- 仓库 Settings → Actions → General → Workflow permissions 设为 **Read and write permissions**（推 GHCR 需要 `packages: write`；workflow 文件里已声明）。
- 私有仓库：VPS 拉取镜像要一个只有 `read:packages` 权限的 classic token（公开仓库不需要）。配额见「私有仓库配额」。

**VPS**（Debian 12，x86_64，内存 ≥ 512 MB）
- 80 / 443 空闲，安全组放行；certbot 申请证书时要用。
- 域名 A 记录已指向 VPS。
- 按「一次性准备」装好 Podman、nginx、certbot。

## 一次性准备（root）

```bash
apt-get update && apt-get install -y podman uidmap fuse-overlayfs slirp4netns dbus-user-session \
    nginx certbot python3-certbot-nginx

# 运行容器的普通用户（已有则跳过）。家目录放容器存储，必须是真实可写目录
useradd --system --home-dir /opt/novel --create-home --shell /usr/sbin/nologin novel
usermod --add-subuids 100000-165535 --add-subgids 100000-165535 novel   # rootless 的子 UID/GID 范围
loginctl enable-linger novel        # 开机就建好 /run/user/<uid>，服务才能跑在 novel 的用户 slice 里
id -u novel                         # 下文把 <uid> 换成这个值（示例为 999）
```

rootless 存储驱动：Debian 12 的 `containers-common` 不带 `storage.conf`，不配置会退回 `vfs`（慢且占盘）。

```bash
install -d -m 700 -o novel -g novel /opt/novel/.config/containers
cat > /opt/novel/.config/containers/storage.conf <<EOF
[storage]
driver = "overlay"
runroot = "/run/user/$(id -u novel)"
graphroot = "/opt/novel/.local/share/containers/storage"

[storage.options.overlay]
mount_program = "/usr/bin/fuse-overlayfs"
EOF
chown novel:novel /opt/novel/.config/containers/storage.conf && chmod 600 /opt/novel/.config/containers/storage.conf
```

私有仓库登录（公开仓库跳过）：

```bash
cd /opt/novel && runuser -u novel -- env XDG_RUNTIME_DIR=/run/user/999 podman login ghcr.io
# 用户名 = GitHub 账号，密码 = read:packages token；凭据写入 /opt/novel/.config/containers/auth.json
```

> 以 root 手工执行 podman 时必须 `cd /opt/novel` 再 `runuser -u novel -- env XDG_RUNTIME_DIR=/run/user/999 podman …`，否则报 `cannot chdir to /root`；此时还会提示 `cgroupv2 manager is set to systemd but there is no systemd user session`，只影响手工命令，systemd 单元里不会出现。

## 首次部署

```bash
# 1. 配置与数据目录
install -d -o novel -g novel -m 750 /opt/novel/app /opt/novel/app/runtime-data
install -o novel -g novel -m 644 deploy/backend-config.production.toml /opt/novel/app/backend-config.toml
install -o novel -g novel -m 600 deploy/podman/elab-app.env /opt/novel/app/elab-app.env
vi /opt/novel/app/backend-config.toml    # app_base_url = https://<域名>；其余按需
vi /opt/novel/app/elab-app.env          # 填 BOOTSTRAP_DEFAULT_EMAIL / BOOTSTRAP_DEFAULT_PASSWORD
```

配置文件里的相对路径相对容器内 cwd `/app`，所以 `./runtime-data/` 就是挂载进来的数据目录；`log_file` 已指向 `./runtime-data/logs/`（镜像更新时 `/app` 会被整体替换，日志不能放那里）。

```bash
# 2. 服务
install -m 644 deploy/podman/elab-app.service /etc/systemd/system/elab-app.service
install -m 755 deploy/podman/update.sh /opt/novel/app/update.sh
systemctl daemon-reload && systemctl enable --now elab-app
systemctl status elab-app --no-pager
journalctl -u elab-app -n 50 --no-pager       # 容器日志走 journal
curl -s http://127.0.0.1:8080/api/v1/health
```

`elab-app.service` 里 `podman run` **在前台跑**（不加 `-d`，也不加 `--rm`），它就是单元的主进程：`Type=notify` + `--sdnotify=conmon` 让 conmon 启动后通知 systemd，`systemctl start` 返回时容器已在运行；容器挂了 podman 跟着退出，`Restart=always` 拉起新的，`ExecStopPost` 负责删旧容器。停单元走 `KillSignal=SIGINT`：podman 原样转发给容器里的 app（它只处理 ctrl_c 做优雅退出；app 是容器 PID 1，默认的 SIGTERM 会被内核忽略），实测 2 秒内停下。镜像名写在单元文件末尾，默认 `ghcr.io/wokkclock/e-valtuil-labw-m2x9/app:latest`，换成别的版本改这一行再 `daemon-reload`。

```bash
# 3. 站点与证书（把 <域名> 换成自己的）
sed 's/your-domain.example/<域名>/' deploy/nginx/elab.conf > /etc/nginx/sites-available/elab.conf
ln -sf /etc/nginx/sites-available/elab.conf /etc/nginx/sites-enabled/elab.conf
rm -f /etc/nginx/sites-enabled/default
nginx -t && systemctl reload nginx
certbot --nginx -d <域名> --redirect -m <邮箱> --agree-tos -n    # 申请证书、自动加 443 与 80→443 跳转；续期由 certbot.timer 负责
```

打开 `https://<域名>`，用 `elab-app.env` 里的 bootstrap 账户登录。

## 账户

- 首次启动时 `docker/entrypoint.sh` 用 `BOOTSTRAP_DEFAULT_EMAIL/PASSWORD` 调 `./app admin user create --admin` 创建首个**管理员**；每次启动都会执行，已存在（`already registered`）则跳过。
- 自助注册默认关闭（`auth_registration_enabled = false`，依赖 SMTP 验证码）。其他账户由管理员在网页「设置 → 账户管理」创建、重置密码。
- 首个管理员建好后可以清空 `elab-app.env` 里的两个变量（二者必须同时有值或同时为空，否则容器启动报错）。

## 更新版本

```bash
git tag v0.1.1 && git push origin v0.1.1       # Actions 构建并推送 :0.1.1 与 :latest
ssh root@<VPS> /opt/novel/app/update.sh         # 拉镜像 → 停服 → 备份 app.db（保留 5 份）→ 启动 → 健康检查 → 清理旧镜像
```

- 推 `master` 时只有改了 `Dockerfile` / `.dockerignore` / `docker/` 才构建 `sha-<短哈希>` 版本（不碰 `latest`）；只改 `server/` `web/` 代码不触发。打 tag 前想试一次构建，在 Actions 页面手动 Run workflow，同样出 `sha-<短哈希>` 版本。
- 镜像只替换程序，数据目录是挂载进去的，升级不动数据；数据库迁移在启动时自动执行。`20261216000003`（译文按流水线分表）不回填旧译文，从该版本之前升级的章节需要重译。
- 要固定某个版本：把单元文件里的 `:latest` 改成 `:0.1.1`，`daemon-reload` 后重启。

## 备份与恢复

备份对象只有 `/opt/novel/app/runtime-data/`（`app.db` + `uploads/` + `covers/`）：

```bash
systemctl stop elab-app
tar -C /opt/novel/app -czf /root/elab-runtime-$(date +%F).tgz runtime-data
systemctl start elab-app
```

恢复：停服 → 解包覆盖 `runtime-data/` → `chown -R novel:novel` → 启动。证书在 `/etc/letsencrypt/`，certbot 自动续期，不需要备份。

## 迁移开发数据（可选）

把本地 `server/runtime-data/` 的内容（`app.db`、`uploads/`、`covers/`）复制到 `/opt/novel/app/runtime-data/`，`chown -R novel:novel` 后再首次启动：

```bash
scp -r server/runtime-data/* root@<VPS>:/opt/novel/app/runtime-data/
```

开发库里的用户会一并带过去；`elab-app.env` 的 bootstrap 账户若与已有邮箱冲突会按「已存在」跳过。

## 私有仓库配额

- Actions：每月 2000 分钟（无缓存的一次完整构建通常几十分钟，命中层缓存时几分钟）。公开仓库不限。
- GHCR：500 MB 存储。每个镜像版本解压后约 100–200 MB，版本多了会超出；定期在 GitHub 仓库 Packages 页面删除旧版本，VPS 端 `update.sh` 末尾的 `podman image prune -f` 只清本机不再引用的层。

## 附录：本地构建镜像直接部署（不经过 GitHub Actions）

镜像内容与 Actions 构建的完全一样（同一个 `Dockerfile`）。开发机上用 Podman 或 Docker 在仓库根目录构建，**tag 必须和单元文件里的镜像名一致**（默认 `ghcr.io/wokkclock/e-valtuil-labw-m2x9/app:latest`），VPS 上就不用改单元文件：

```bash
podman build -t ghcr.io/wokkclock/e-valtuil-labw-m2x9/app:latest .   # Docker 把 podman 换成 docker 即可；Dockerfile 默认清华源
podman save ghcr.io/wokkclock/e-valtuil-labw-m2x9/app:latest | gzip > elab-app.tar.gz
scp elab-app.tar.gz root@<VPS>:/tmp/
```

VPS 上以 `novel` 身份载入后重启（不要用 `update.sh`，它会去 GHCR 拉取）：

```bash
cd /opt/novel && runuser -u novel -- env XDG_RUNTIME_DIR=/run/user/999 podman load -i /tmp/elab-app.tar.gz
systemctl restart elab-app && curl -s http://127.0.0.1:8080/api/v1/health
```

首次部署按上文「首次部署」的 1、2、3 步做，只是把「拉取镜像」换成这里的 `podman load`。每次要上线新代码就重复 build → save → scp → load → restart；配好 GitHub 后再切回 `update.sh` 路线，单元文件不用动。

## 常见问题

- **`systemctl stop elab-app` 要等 40 秒才停、状态变 failed**：说明 stop 没走到 SIGINT。检查单元里是否还有 `KillSignal=SIGINT`，以及 `podman run` 是否带 `--stop-signal=SIGINT`。不要改回 `-d + --cidfile` 的写法：`podman run -d` 启动完就退出，systemd 会认为主进程没了而无限重启，残留的 cid 文件还会让下一次启动报 `container id file exists`。
- **`systemctl start` 立刻失败，exit 125，journal 里没有原因**：podman 的报错不一定进 journal。临时在单元 `[Service]` 下加 `StandardOutput=append:/tmp/elab-debug.log` 和 `StandardError=append:/tmp/elab-debug.log`，再 start 一次看文件。
- **permission denied 写 runtime-data**：目录及文件必须属于 `novel`（`chown -R novel:novel /opt/novel/app/runtime-data`）。rootless 下容器内 root 就是宿主机的 novel，不会映射成别的 UID。
- **`--memory=320m` 不生效**：日志提示 `memory controller is not delegated` 时，容器照常启动但不受此限制，可忽略。
- **拉镜像 401 / 403**：私有仓库 token 缺 `read:packages`，或 token 的 repo access 不含该仓库；重新 `podman login ghcr.io`。
- **80/443 被占**：`ss -ltnp` 查看；本路线里容器只绑 `127.0.0.1:8080`，80/443 必须留给 nginx。
- **看日志**：`journalctl -u elab-app -f`（容器 stdout/stderr）；文件日志在 `/opt/novel/app/runtime-data/logs/app.log`。不要把 `log_file` 改到 `/app/logs`——镜像更新时会被整体替换。
