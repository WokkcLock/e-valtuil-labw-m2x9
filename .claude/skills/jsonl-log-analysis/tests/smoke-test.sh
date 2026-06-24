#!/usr/bin/env bash
# 冒烟测试：针对 fixture 验证各脚本输出。
# 用法：bash tests/smoke-test.sh
# 任一断言失败则非零退出。
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SCRIPTS="$ROOT/scripts"
FIXTURE="$ROOT/../../../server/tmp-dir/logs/premium-example-20260624-175444.log"

if [[ ! -r "$FIXTURE" ]]; then
  echo "SKIP: fixture not found at $FIXTURE" >&2
  exit 77
fi

PASS=0; FAIL=0
assert_eq() { # desc expected actual
  if [[ "$2" == "$3" ]]; then echo "ok   - $1"; PASS=$((PASS+1));
  else echo "FAIL - $1"; echo "    expected: $2"; echo "    actual:   $3"; FAIL=$((FAIL+1)); fi
}
assert_contains() { # desc haystack needle
  if printf '%s' "$2" | grep -qF "$3"; then echo "ok   - $1"; PASS=$((PASS+1));
  else echo "FAIL - $1 (needle not found)"; FAIL=$((FAIL+1)); fi
}

echo "=== smoke tests ==="

# Task 断言将在后续步骤追加于此标记下方
# __APPEND_POINT__

# --- Task 2: lib.jq ---
# safe_fromjson: 合法 JSON 字符串 → 解析；非法 → null
# 注意：jq 默认按 JSON 解析输入。要喂"字符串"输入，需用 JSON 字符串字面量
# （外层引号包裹），否则裸 token / 对象会被 jq 当作已解析值，fromjson 报错。
out=$(printf '%s' '"{\"a\":1}"' | jq -c "$(cat "$SCRIPTS/lib.jq")
(. | safe_fromjson)")
assert_eq "lib: safe_fromjson parses json" '{"a":1}' "$out"

out=$(printf '%s' '"not-json"' | jq -c "$(cat "$SCRIPTS/lib.jq")
(. | safe_fromjson)")
assert_eq "lib: safe_fromjson returns null on bad" 'null' "$out"

# trunc: 长字符串截断并标注
out=$(echo '"abcdefghij"' | jq -r "$(cat "$SCRIPTS/lib.jq")
(. | trunc(5))")
assert_contains "lib: trunc marks tail" "$out" "truncated 5 chars"

# trunc_body: .fields.body 被截断
out=$(printf '%s' '{"fields":{"body":"'"$(printf 'x%.0s' {1..1000})"'"}}' \
  | jq -r "$(cat "$SCRIPTS/lib.jq")
trunc_body(50) | .fields.body | length")
# 截断后 body 长度 = 50 前缀 + 24 后缀("...[truncated 950 chars]") = 74
assert_eq "lib: trunc_body caps length" "74" "$out"

# project: 丢弃 body，保留 message 与其它 fields
out=$(printf '%s' '{"timestamp":"t","level":"INFO","target":"tg","fields":{"message":"m","body":"BIG","k":1}}' \
  | jq -c "$(cat "$SCRIPTS/lib.jq")
project")
assert_eq "lib: project drops body" \
  '{"timestamp":"t","level":"INFO","target":"tg","message":"m","fields":{"k":1}}' "$out"

# project_with_body: 保留截断后的 body
out=$(printf '%s' '{"timestamp":"t","level":"INFO","target":"tg","fields":{"message":"m","body":"'"$(printf 'x%.0s' {1..100})"'","k":1}}' \
  | jq -c "$(cat "$SCRIPTS/lib.jq")
project_with_body(20)")
assert_contains "lib: project_with_body keeps truncated body" "$out" "truncated"

# --- Task 3: overview.sh ---
ov="$("$SCRIPTS/overview.sh" "$FIXTURE")"
# level 计数行存在
assert_contains "overview: lists DEBUG count"  "$ov" 'DEBUG'
assert_contains "overview: lists level header" "$ov" '== level counts =='
assert_contains "overview: time span header"   "$ov" '== time span =='
assert_contains "overview: big lines header"   "$ov" '== big lines'
assert_contains "overview: detects big body line" "$ov" 'LLM chat request body'

# --- Task 4: filter-by.sh ---
fb="$("$SCRIPTS/filter-by.sh" "$FIXTURE" --key chapter_idx --val 0 --val-type number)"
assert_contains "filter-by: numeric chapter_idx=0 hits bootstrap" "$fb" 'bootstrap: state updated'

# 字符串类型
fb2="$("$SCRIPTS/filter-by.sh" "$FIXTURE" --key level --val ERROR)"
assert_contains "filter-by: level=ERROR hits api error" "$fb2" 'LLM chat API error response'

# 无匹配返回空但不崩
fb3="$("$SCRIPTS/filter-by.sh" "$FIXTURE" --key chapter_idx --val 999 --val-type number)"
assert_eq "filter-by: no-match yields empty" "" "$(printf '%s' "$fb3" | tr -d ' \n')"

# --- Task 5: errors.sh ---
er="$("$SCRIPTS/errors.sh" "$FIXTURE")"
err_lines=$(printf '%s\n' "$er" | grep -cE '"level":"(ERROR|WARN)"')
assert_eq "errors: extracts exactly 8 ERROR/WARN" "8" "$err_lines"
assert_contains "errors: includes translate failure" "$er" 'translate segment failed'
assert_contains "errors: includes api error response" "$er" 'LLM chat API error response'

# 上下文窗口
erc="$("$SCRIPTS/errors.sh" "$FIXTURE" --context 2)"
ctx_lines=$(printf '%s\n' "$erc" | grep -c '"level"')
assert_eq "errors: --context widens output (>8)" "1" "$([ $(printf '%s\n' "$erc" | grep -c '"level"') -gt 8 ] && echo 1 || echo 0)"

echo "=== result: $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]] || exit 1
