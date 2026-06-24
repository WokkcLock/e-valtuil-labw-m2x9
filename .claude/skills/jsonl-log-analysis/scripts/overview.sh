#!/usr/bin/env bash
# overview.sh — 日志总览：level/target/message 统计 + 时间跨度 + 大行清单
# 用法: overview.sh <logfile> [big_threshold_chars=10000]
set -uo pipefail

LOG="${1:?usage: overview.sh <logfile> [big_threshold]}"
BIG="${2:-10000}"
[[ -r "$LOG" ]] || { echo "error: cannot read $LOG" >&2; exit 1; }

DIR="$(cd "$(dirname "$0")" && pwd)"
JQLIB="$(cat "$DIR/lib.jq")"

echo "== level counts =="
jq -r "${JQLIB}
.level" "$LOG" | sort | uniq -c | sort -rn

echo "== target counts (top 15) =="
jq -r "${JQLIB}
.target" "$LOG" | sort | uniq -c | sort -rn | head -15

echo "== message counts (top 20) =="
# 强制单行：把多行 message 折叠（换行→空格），避免污染频次统计；
# 并截断超长 message 值（个别 debug 行的 message 本身是巨大 JSON），防止灌入大正文
jq -r "${JQLIB}
.fields.message | gsub(\"\\n\"; \" \") | gsub(\"\\r\"; \" \")
| if length > 200 then .[0:200] + \"...\" else . end" "$LOG" \
  | sort | uniq -c | sort -rn | head -20

echo "== time span =="
echo "first: $(jq -r '.timestamp' "$LOG" | head -1)"
echo "last : $(jq -r '.timestamp' "$LOG" | tail -1)"

echo "== big lines (>${BIG} chars) =="
awk -v t="$BIG" '{ print length"\t"NR }' "$LOG" \
  | awk -F'\t' -v t="$BIG" '$1 > t { print $2 }' \
  | while IFS= read -r nr; do
      msg=$(sed -n "${nr}p" "$LOG" | jq -r '.fields.message // "??"' 2>/dev/null)
      len=$(sed -n "${nr}p" "$LOG" | awk '{ print length }')
      echo "line $nr: $len chars  message=$msg"
    done
