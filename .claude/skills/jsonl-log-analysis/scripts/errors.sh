#!/usr/bin/env bash
# errors.sh — 抽取 ERROR/WARN 及上下文窗口（同窗口内的所有 level）
# 用法: errors.sh <logfile> [--context N] [--target T]
set -uo pipefail

LOG="${1:?usage: errors.sh <logfile> [--context N] [--target T]}"; shift
[[ -r "$LOG" ]] || { echo "error: cannot read $LOG" >&2; exit 1; }

DIR="$(cd "$(dirname "$0")" && pwd)"
JQLIB="$(cat "$DIR/lib.jq")"

ctx=0; target=""; tgt_filter=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --context) ctx="$2"; shift 2;;
    # tgt_filter 带尾随 " | "：非空时拼成 `select(...) | trunc_body | project`，空时直接 `trunc_body | project`
    --target)  target="$2"; tgt_filter="select(.target==\"$2\") | "; shift 2;;
    *) echo "unknown arg: $1" >&2; exit 2;;
  esac
done

# 命中 ERROR/WARN 的行号（兼容 bash 3.2，不使用 mapfile）
NRS=()
while IFS= read -r line; do NRS+=("$line"); done \
  < <(rg -n '"level":"(ERROR|WARN)"' "$LOG" | cut -d: -f1)

for nr in "${NRS[@]}"; do
  start=$((nr - ctx)); [[ $start -lt 1 ]] && start=1
  end=$((nr + ctx))
  sed -n "${start},${end}p" "$LOG" \
    | jq -c "${JQLIB}
${tgt_filter}trunc_body(500) | project" 2>/dev/null
done
