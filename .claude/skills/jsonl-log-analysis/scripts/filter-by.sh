#!/usr/bin/env bash
# filter-by.sh — 通用两段式过滤：rg 粗筛 -> jq 精确 select
# 用法: filter-by.sh <logfile> --key <field> --val <value> [--val-type string|number|bool]
#       可重复 --key/--val 组合（AND）。输出已截断 body 的 project 视图。
set -uo pipefail

LOG="${1:?usage: filter-by.sh <logfile> --key K --val V [--val-type T]}"
shift
[[ -r "$LOG" ]] || { echo "error: cannot read $LOG" >&2; exit 1; }

DIR="$(cd "$(dirname "$0")" && pwd)"
JQLIB="$(cat "$DIR/lib.jq")"

keys=(); vals=(); vtypes=()
cur_key=""; cur_vtype="string"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --key)       cur_key="$2"; shift 2;;
    --val)       keys+=("$cur_key"); vals+=("$2"); vtypes+=("$cur_vtype"); shift 2;;
    # --val-type 后置修饰刚提交的 --val（允许 --key K --val V --val-type T 用法）
    --val-type)
      if [[ ${#vtypes[@]} -gt 0 ]]; then vtypes[$((${#vtypes[@]}-1))]="$2"; fi
      shift 2;;
    *) echo "unknown arg: $1" >&2; exit 2;;
  esac
done
[[ ${#keys[@]} -gt 0 ]] || { echo "error: need at least one --key/--val pair" >&2; exit 2; }

# 1) jq 值字面量 + select 合取
# 已知顶层字段（level/target/timestamp）用 .${k}，其余业务字段用 .fields.${k}
top_level_re='^(level|target|timestamp)$'
selects=""
primary=""
for i in "${!keys[@]}"; do
  k="${keys[$i]}"; v="${vals[$i]}"; t="${vtypes[$i]}"
  case "$t" in
    number|bool|null) jval="$v";;
    *) jval="\"$v\"";;
  esac
  # rg 粗筛模式：JSON 文本字面量（tracing 无空格："k":v 或 "k":"v"）
  case "$t" in
    number|bool|null) rgpat="\"${k}\":${v}";;
    *) rgpat="\"${k}\":\"${v}\"";;
  esac
  if [[ "$k" =~ $top_level_re ]]; then jpath=".${k}"; else jpath=".fields.${k}"; fi
  # 用管道链 select() 实现 AND：jq 中 `and` 优先级高于 `|` 且会把对象求值为布尔，
  # 因此多条件必须链式 select(c1) | select(c2)，每个 select 原样透传匹配的输入。
  selects+="select(${jpath} == ${jval}) | "
  # 用第一个 rg 模式粗筛（多条件时其余由 jq 兜底）
  [[ $i -eq 0 ]] && primary="$rgpat"
done
selects="${selects% | }"   # 去尾 " | "

# 2) 两段式：rg 粗筛 -> jq 精确 select + project
# 过滤后的结果集通常很小，可收集后判断是否空匹配并给出提示（spec §6）
result=$(rg -F -N -- "$primary" "$LOG" 2>/dev/null \
  | jq -c "${JQLIB}
${selects} | trunc_body(500) | project")
if [[ -z "$result" ]]; then
  echo "no matching lines for ${keys[*]} = ${vals[*]}" >&2
else
  printf '%s\n' "$result"
fi
