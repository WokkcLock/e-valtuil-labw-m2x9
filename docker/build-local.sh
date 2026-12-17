#!/usr/bin/env bash
# 本地（国内）构建镜像：软件源换成清华源，其余与 GitHub Actions 构建出来的镜像完全一致。
# 用法：docker/build-local.sh [镜像名:tag]，默认 elab-rs/app:dev。用 Docker 就把 podman 换成 docker。
set -euo pipefail
cd "$(dirname "$0")/.."
tag="${1:-elab-rs/app:dev}"
exec podman build \
  --build-arg CARGO_REGISTRY=sparse+https://mirrors.tuna.tsinghua.edu.cn/crates.io-index/ \
  --build-arg NPM_REGISTRY=https://registry.npmmirror.com \
  --build-arg APT_MIRROR=mirrors.tuna.tsinghua.edu.cn \
  --build-arg SECURITY_MIRROR=mirrors.tuna.tsinghua.edu.cn \
  -t "$tag" .
