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
# §7.1 精确计数：DEBUG 应为 73
debug_cnt=$(printf '%s\n' "$ov" | awk '/== level counts ==/{f=1;next} /== target counts/{f=0} f' \
  | awk '$2=="DEBUG"{print $1}')
assert_eq "overview: DEBUG count is 73" "73" "$debug_cnt"
# §7.5 不灌入大正文：overview 任意单行 < 100000 字符
maxln=$(printf '%s\n' "$ov" | awk '{print length}' | sort -n | tail -1)
assert_eq "overview: no 80K body leak (max line < 100000)" "1" "$([ -z "$maxln" -o "$maxln" -lt 100000 ] && echo 1 || echo 0)"

# --- Task 4: filter-by.sh ---
fb="$("$SCRIPTS/filter-by.sh" "$FIXTURE" --key chapter_idx --val 0 --val-type number)"
assert_contains "filter-by: numeric chapter_idx=0 hits bootstrap" "$fb" 'bootstrap: state updated'

# 字符串类型
fb2="$("$SCRIPTS/filter-by.sh" "$FIXTURE" --key level --val ERROR)"
assert_contains "filter-by: level=ERROR hits api error" "$fb2" 'LLM chat API error response'

# 无匹配返回空但不崩
fb3="$("$SCRIPTS/filter-by.sh" "$FIXTURE" --key chapter_idx --val 999 --val-type number)"
assert_eq "filter-by: no-match yields empty" "" "$(printf '%s' "$fb3" | tr -d ' \n')"

# 多条件 AND：level=ERROR 且 target=openai_chat —— 命中 LLM chat API error response，
# 且输出必须是真实数据（非 jq `and` 优先级 bug 产生的 null 对象）
fb4="$("$SCRIPTS/filter-by.sh" "$FIXTURE" --key level --val ERROR \
        --key target --val 'elab_server::modules::translation::providers::openai_chat')"
assert_contains "filter-by: multi-AND hits api error" "$fb4" 'LLM chat API error response'
assert_eq "filter-by: multi-AND preserves real level (not null-bug)" "1" \
  "$(printf '%s\n' "$fb4" | jq -r 'select(.level=="ERROR") | 1' 2>/dev/null | head -1)"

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

# --target 过滤：只保留指定 target 的错误行（防 jq 拼接语法回归）
ert="$("$SCRIPTS/errors.sh" "$FIXTURE" --target 'elab_server::modules::translation::providers::openai_chat')"
assert_contains "errors: --target keeps openai_chat api error" "$ert" 'LLM chat API error response'
assert_eq "errors: --target excludes other targets" "1" \
  "$([ -z "$(printf '%s\n' "$ert" | grep -F 'translate segment failed')" ] && echo 1 || echo 0)"

# --- Task 6: trace-flow.sh ---
tf="$("$SCRIPTS/trace-flow.sh" "$FIXTURE" --chapter-idx 0)"
assert_contains "trace-flow: chapter 0 shows bootstrap state" "$tf" 'bootstrap: state updated'
# 默认不含完整 body
assert_eq "trace-flow: default excludes body field" "1" \
  "$([ -z "$(printf '%s\n' "$tf" | jq -r '.fields.body // empty' 2>/dev/null)" ] && echo 1 || echo 0)"

# --with-body 出现截断 body
# 注：fixture 中带 body 的 LLM 行（openai_chat target）不带 chapter_idx，故此处
# 仅按 target 过滤以获得含 body 的行，验证 --with-body 机制。
tfb="$("$SCRIPTS/trace-flow.sh" "$FIXTURE" --target 'elab_server::modules::translation::providers::openai_chat' --with-body)"
assert_eq "trace-flow: --with-body includes body field" "1" \
  "$([ -n "$(printf '%s\n' "$tfb" | jq -r '.fields.body // empty' 2>/dev/null)" ] && echo 1 || echo 0)"

# --- Task 7: body-drill.sh ---
# 默认安全投影：取第 2 行（首条 request body 行需先用 overview 定位；此处用 --message）
bd="$("$SCRIPTS/body-drill.sh" "$FIXTURE" --message 'LLM chat request body' --count 1)"
assert_eq "body-drill: default model" 'doubao-seed-2-0-lite-260428' \
  "$(printf '%s\n' "$bd" | jq -r '.model // empty' | head -1)"
assert_eq "body-drill: default messages_count=2" "2" \
  "$(printf '%s\n' "$bd" | jq -r '.messages_count // empty' | head -1)"
assert_eq "body-drill: default roles" '["system","user"]' \
  "$(printf '%s\n' "$bd" | jq -c '.roles // empty' | head -1)"

# 自定义路径
bd2="$("$SCRIPTS/body-drill.sh" "$FIXTURE" --message 'LLM chat request body' --count 1 --path model,max_tokens)"
assert_eq "body-drill: custom max_tokens" "30000" \
  "$(printf '%s\n' "$bd2" | jq -r '.max_tokens // empty' | head -1)"

echo "=== result: $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]] || exit 1
