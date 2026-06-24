#!/usr/bin/env bash
# trace-flow.sh — 按结构化标识跟踪任务流，按时序输出
# 用法: trace-flow.sh <logfile> [--chapter-idx N] [--segment-idx N]
#                       [--field key=val]... [--target T] [--with-body]
set -uo pipefail

LOG="${1:?usage: trace-flow.sh <logfile> [--chapter-idx N] [--segment-idx N] [--field K=V]... [--target T] [--with-body]}"; shift
[[ -r "$LOG" ]] || { echo "error: cannot read $LOG" >&2; exit 1; }

DIR="$(cd "$(dirname "$0")" && pwd)"
JQLIB="$(cat "$DIR/lib.jq")"

with_body=0; selects=""
add_sel() { selects+="select(.fields.$1 == $2) and "; }
while [[ $# -gt 0 ]]; do
  case "$1" in
    --chapter-idx) add_sel "chapter_idx" "$2"; shift 2;;
    --segment-idx) add_sel "segment_idx" "$2"; shift 2;;
    --target)      selects+="select(.target == \"$2\") and "; shift 2;;
    --field)
      k="${2%%=*}"; v="${2#*=}"
      # 数字自动识别
      if [[ "$v" =~ ^-?[0-9]+$ ]]; then add_sel "$k" "$v"
      elif [[ "$v" == "true" || "$v" == "false" || "$v" == "null" ]]; then add_sel "$k" "$v"
      else add_sel "$k" "\"$v\""; fi
      shift 2;;
    --with-body) with_body=1; shift;;
    *) echo "unknown arg: $1" >&2; exit 2;;
  esac
done
selects="${selects% and }"; [[ -z "$selects" ]] && selects="select(true)"

if [[ $with_body -eq 1 ]]; then
  proj="project_with_body(1000)"
else
  proj="project"
fi

jq -c "${JQLIB}
${selects} | ${proj}" "$LOG"
