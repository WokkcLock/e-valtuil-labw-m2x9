#!/usr/bin/env bash
# body-drill.sh — 从 LLM 请求/响应 body 中按路径"取肉"
# 用法: body-drill.sh <logfile> (--message <regex> | --line <N>)
#                      [--path expr[,expr...]] [--count N] [--full]
#   --path:  fromjson 后的 jq 表达式（逗号分隔），每个作为输出对象的一个键
#            默认: model, messages_count, roles, schema_name
#   --count: 只输出前 N 条匹配（默认 1，防灌入大量 body）
#   --full:  输出完整 fromjson 结果（不截断，谨慎使用）
set -uo pipefail

LOG="${1:?usage: body-drill.sh <logfile> (--message R | --line N) [--path ..] [--count N] [--full]}"; shift
[[ -r "$LOG" ]] || { echo "error: cannot read $LOG" >&2; exit 1; }

DIR="$(cd "$(dirname "$0")" && pwd)"
JQLIB="$(cat "$DIR/lib.jq")"

msg=""; line=""; paths=""; count=1; full=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --message) msg="$2"; shift 2;;
    --line)    line="$2"; shift 2;;
    --path)    paths="$2"; shift 2;;
    --count)   count="$2"; shift 2;;
    --full)    full=1; shift;;
    *) echo "unknown arg: $1" >&2; exit 2;;
  esac
done

# 选择源
if [[ -n "$line" ]]; then
  src() { sed -n "${line}p" "$LOG"; }
elif [[ -n "$msg" ]]; then
  src() { rg -F -- "$msg" "$LOG" | head -n "${count}"; }
else
  echo "error: need --message or --line" >&2; exit 2
fi

# 构造投影对象
if [[ $full -eq 1 ]]; then
  proj="."
elif [[ -n "$paths" ]]; then
  obj=""
  IFS=',' read -ra arr <<< "$paths"
  # 每个路径作为输出对象的键；值用 .path 形式（jq 字段访问），自动补点
  for p in "${arr[@]}"; do obj+="\"${p}\":(.${p}),"; done
  obj="{${obj%,}}"
  proj="$obj"
else
  proj='{model, messages_count:(.messages|length), roles:[.messages[].role], schema_name:.response_format.json_schema.name}'
fi

src | jq "${JQLIB}
(.fields.body | safe_fromjson) | ${proj}"
