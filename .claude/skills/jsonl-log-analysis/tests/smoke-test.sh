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

echo "=== result: $PASS passed, $FAIL failed ==="
[[ $FAIL -eq 0 ]] || exit 1
