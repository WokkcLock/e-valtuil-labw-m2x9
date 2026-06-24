# JSONL 日志分析 Skill 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 构建本项目专用的 Claude Code skill `jsonl-log-analysis`，流式分析 tracing JSONL 日志（概览/错误排查/任务流跟踪/通用 ID 过滤/body 取肉），永不整文件读入。

**Architecture:** 纯 shell + jq + rg。共享 `lib.jq` 函数库（截断/投影/钻取）+ 5 个薄场景脚本 + SKILL.md 调度手册。核心策略为两段式过滤：`rg` 粗筛（极快，跳过 80K+ body 行）→ `jq` 精确 `select` 校验 + 投影。所有输出默认截断 `fields.body`。

**Tech Stack:** bash（`set -euo pipefail`）、jq ≥ 1.6、ripgrep（rg）、GNU awk/sed。无 Rust、无 Node。

**测试夹具（已存在，勿改动）：** `server/tmp-dir/logs/premium-example-20260624-175444.log`（996K，109 行；level 分布 DEBUG×73 / TRACE×24 / ERROR×4 / INFO×4 / WARN×4）。

**重要约束（每个脚本必须遵守）：**
- 永远流式（`jq -c` / `rg` / `awk` 逐行），禁止 `cat` 整文件到变量、禁止任何工具读全文到内存后截断。
- 默认截断 `fields.body` 到 500 字符；`--full` / `--with-body` 是显式例外。
- 字段名参数化，不写死业务字段。

**jq 库加载约定（所有脚本统一）：** 通过把 `lib.jq` 文本读入 shell 变量后拼接到 jq 程序前部：
```bash
DIR="$(cd "$(dirname "$0")" && pwd)"
JQLIB="$(cat "$DIR/lib.jq")"
jq -c "${JQLIB}
<main filter>" "$LOG"
```
这样 `lib.jq` 里的 `def` 与脚本主过滤组成同一个 jq 程序，零依赖 jq 模块/include 机制。

---

## 文件结构

```
.claude/skills/jsonl-log-analysis/
├── SKILL.md                         # 调度手册：触发条件/字段契约/决策树/安全规则
├── scripts/
│   ├── lib.jq                       # 共享 jq 函数：safe_fromjson / trunc / trunc_body / project / project_with_body
│   ├── overview.sh                  # 总览：level/target/message 统计 + 时间跨度 + 大行清单
│   ├── filter-by.sh                 # 通用 ID 字段两段式过滤（最基础原语）
│   ├── errors.sh                    # ERROR/WARN 抽取 + 上下文窗口
│   ├── trace-flow.sh                # 按结构化标识跟踪任务流
│   └── body-drill.sh                # body fromjson + 路径投影
├── references/
│   └── recipes.md                   # jq/rg 临时手拼配方速查
└── tests/
    └── smoke-test.sh                # 针对 fixture 的冒烟断言（逐步增量构建）
```

**职责边界：**
- `lib.jq` —— 唯一的 jq 公共逻辑，所有脚本共用；改它要跑全部冒烟。
- 5 个脚本 —— 互不依赖，只依赖 `lib.jq`；每个独立可测。
- `SKILL.md` —— 只做"何时调用哪个"的调度，不含可执行逻辑。
- `tests/smoke-test.sh` —— 唯一验证入口；每个脚本任务向其追加断言块。

---

## Task 1: 脚手架 + 冒烟测试骨架

**Files:**
- Create: `.claude/skills/jsonl-log-analysis/scripts/lib.jq`（空占位，仅注释）
- Create: `.claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
- Create: `.claude/skills/jsonl-log-analysis/references/recipes.md`（空占位）

- [ ] **Step 1: 创建目录结构与占位文件**

```bash
mkdir -p .claude/skills/jsonl-log-analysis/scripts \
         .claude/skills/jsonl-log-analysis/references \
         .claude/skills/jsonl-log-analysis/tests
```

写入 `.claude/skills/jsonl-log-analysis/scripts/lib.jq`（占位，仅注释，Task 2 填充）：
```jq
# lib.jq — jsonl-log-analysis 共享 jq 函数库
# 实际函数定义在 Task 2 中加入。此占位确保 jq 程序拼接语法可用。
```

写入 `.claude/skills/jsonl-log-analysis/references/recipes.md`（占位）：
```markdown
# jq/rg 配方速查

（Task 9 填充）
```

- [ ] **Step 2: 写冒烟测试骨架**

写入 `.claude/skills/jsonl-log-analysis/tests/smoke-test.sh`：
```bash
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
```

```bash
chmod +x .claude/skills/jsonl-log-analysis/tests/smoke-test.sh
```

- [ ] **Step 3: 运行冒烟测试，验证骨架可跑（此时 0 断言）**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: 输出 `=== smoke tests ===` 与 `=== result: 0 passed, 0 failed ===`，退出码 0。

- [ ] **Step 4: 提交**

```bash
git add .claude/skills/jsonl-log-analysis/
git commit -m "feat(skill): scaffold jsonl-log-analysis skill + smoke harness"
```

---

## Task 2: `lib.jq` 共享函数库

**Files:**
- Modify: `.claude/skills/jsonl-log-analysis/scripts/lib.jq`
- Modify: `.claude/skills/jsonl-log-analysis/tests/smoke-test.sh`（追加 lib 断言）

- [ ] **Step 1: 在 smoke-test.sh 追加 lib 断言（先失败）**

在 `smoke-test.sh` 的 `# __APPEND_POINT__` 下方插入：
```bash
# --- Task 2: lib.jq ---
# safe_fromjson: 合法 JSON 字符串 → 解析；非法 → null
out=$(echo '{"a":1}' | jq -c "$(cat "$SCRIPTS/lib.jq")
(. | safe_fromjson)")
assert_eq "lib: safe_fromjson parses json" '{"a":1}' "$out"

out=$(echo 'not-json' | jq -c "$(cat "$SCRIPTS/lib.jq")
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
```

> 说明：`trunc_body(50)` 后缀为 `"...[truncated N chars]"`，对 1000 长度截到 50 → 后缀 `...[truncated 950 chars]` 共 24 字符（3+11+3+7），50+24=74。

- [ ] **Step 2: 运行冒烟，验证全部失败（脚本未实现函数）**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: 5 个 Task 2 断言 FAIL（jq 报 `safe_fromjson is not defined` 之类），result 非 0。

- [ ] **Step 3: 实现 lib.jq**

将 `scripts/lib.jq` 全文替换为：
```jq
# lib.jq — jsonl-log-analysis 共享 jq 函数库
# 由各脚本通过文本拼接到 jq 程序前部加载（见各脚本的 JQLIB 用法）。

# 安全 fromjson：解析失败返回 null，不抛错
def safe_fromjson:
  (try (fromjson) catch null);

# 截断长字符串：超过 $max 追加 "...[truncated N chars]"
def trunc($max):
  if (type == "string") and (length > $max)
  then .[0:$max] + "...[truncated \(length - $max) chars]"
  else . end;

# 截断 .fields.body（若存在）
def trunc_body($max):
  if (.fields.body // null) != null
  then .fields.body |= trunc($max)
  else . end;

# 轻量投影：丢弃 body，提升 message 到顶层
def project:
  { timestamp, level, target,
    message: .fields.message,
    fields: (.fields | del(.body)) };

# 带截断 body 的投影（用于显式 --with-body）
def project_with_body($max):
  (trunc_body($max) | project)
  | .fields.body = (.fields.body // ($$.fields.body)) ;
```

> 注意：`project_with_body` 中 `del(.body)` 已在 project 内移除 body，故这里在 project 之后把（已截断的）body 重新挂回。重写更清晰的实现见 Step 3b。

- [ ] **Step 3b: 用更清晰的 project_with_body 实现（覆盖 Step 3 该函数）**

`project_with_body` 依赖被 `del` 掉的 body，逻辑绕。改为先保留再截断。将 `lib.jq` 中 `project_with_body` 替换为：
```jq
# 带截断 body 的投影（用于显式 --with-body）
def project_with_body($max):
  { timestamp, level, target,
    message: .fields.message,
    fields: (.fields | trunc_body($max) | .) } ;
```
> 但 `trunc_body` 作用于整个对象（操作 `.fields.body`），需在 `.fields` 上下文内调用。最终实现：
```jq
def project_with_body($max):
  (.fields.body // null) as $b
  | { timestamp, level, target,
      message: .fields.message,
      fields: ((.fields | del(.body)) + (if $b == null then {} else {body: ($b | trunc($max))} end)) };
```

- [ ] **Step 4: 运行冒烟，验证全部通过**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: `=== result: 5 passed, 0 failed ===`，退出码 0。

- [ ] **Step 5: 提交**

```bash
git add .claude/skills/jsonl-log-analysis/scripts/lib.jq \
        .claude/skills/jsonl-log-analysis/tests/smoke-test.sh
git commit -m "feat(skill): lib.jq shared jq functions (safe_fromjson/trunc/project)"
```

---

## Task 3: `overview.sh` 总览脚本

**Files:**
- Create: `.claude/skills/jsonl-log-analysis/scripts/overview.sh`
- Modify: `tests/smoke-test.sh`

- [ ] **Step 1: 追加 overview 断言（先失败）**

在 `# __APPEND_POINT__` 下（Task 2 块之后）插入：
```bash
# --- Task 3: overview.sh ---
ov="$("$SCRIPTS/overview.sh" "$FIXTURE")"
# level 计数行存在
assert_contains "overview: lists DEBUG count"  "$ov" 'DEBUG'
assert_contains "overview: lists level header" "$ov" '== level counts =='
assert_contains "overview: time span header"   "$ov" '== time span =='
assert_contains "overview: big lines header"   "$ov" '== big lines'
assert_contains "overview: detects big body line" "$ov" 'LLM chat request body'
```

- [ ] **Step 2: 运行冒烟验证失败（脚本不存在）**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: Task 3 的 5 条 FAIL（`overview.sh: No such file`）。

- [ ] **Step 3: 实现 overview.sh**

写入 `scripts/overview.sh`：
```bash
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
jq -r "${JQLIB}
.fields.message" "$LOG" | sort | uniq -c | sort -rn | head -20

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
```

```bash
chmod +x .claude/skills/jsonl-log-analysis/scripts/overview.sh
```

- [ ] **Step 4: 运行冒烟验证通过**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: `=== result: 10 passed, 0 failed ===`（Task2 5 + Task3 5）。

- [ ] **Step 5: 人工核对输出合理**

Run: `bash .claude/skills/jsonl-log-analysis/scripts/overview.sh "$PWD/server/tmp-dir/logs/premium-example-20260624-175444.log"`
Expected: DEBUG 计数为 73；big lines 列出多条 `LLM chat request body` / `LLM chat response text`，每条 80K+ 字符。

- [ ] **Step 6: 提交**

```bash
git add .claude/skills/jsonl-log-analysis/scripts/overview.sh \
        .claude/skills/jsonl-log-analysis/tests/smoke-test.sh
git commit -m "feat(skill): overview.sh — log summary + big-line inventory"
```

---

## Task 4: `filter-by.sh` 通用 ID 过滤（两段式）

**Files:**
- Create: `.claude/skills/jsonl-log-analysis/scripts/filter-by.sh`
- Modify: `tests/smoke-test.sh`

- [ ] **Step 1: 追加 filter-by 断言（先失败）**

```bash
# --- Task 4: filter-by.sh ---
fb="$("$SCRIPTS/filter-by.sh" "$FIXTURE" --key chapter_idx --val 0 --val-type number)"
assert_contains "filter-by: numeric chapter_idx=0 hits bootstrap" "$fb" 'bootstrap: state updated'

# 字符串类型
fb2="$("$SCRIPTS/filter-by.sh" "$FIXTURE" --key level --val ERROR)"
assert_contains "filter-by: level=ERROR hits api error" "$fb2" 'LLM chat API error response'

# 无匹配返回空但不崩
fb3="$("$SCRIPTS/filter-by.sh" "$FIXTURE" --key chapter_idx --val 999 --val-type number)"
assert_eq "filter-by: no-match yields empty" "" "$(printf '%s' "$fb3" | tr -d ' \n')"
```

- [ ] **Step 2: 运行冒烟验证失败**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: Task 4 的 3 条 FAIL。

- [ ] **Step 3: 实现 filter-by.sh**

写入 `scripts/filter-by.sh`：
```bash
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
    --val)       keys+=("$cur_key"); vals+=("$2"); vtypes+=("$cur_vtype"); cur_vtype="string"; shift 2;;
    --val-type)  cur_vtype="$2"; shift 2;;
    *) echo "unknown arg: $1" >&2; exit 2;;
  esac
done
[[ ${#keys[@]} -gt 0 ]] || { echo "error: need at least one --key/--val pair" >&2; exit 2; }

# 1) jq 值字面量 + select 合取
selects=""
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
  selects+="select(.fields.${k} == ${jval}) and "
  # 用第一个 rg 模式粗筛（多条件时其余由 jq 兜底）
  [[ $i -eq 0 ]] && primary="$rgpat"
done
selects="${selects% and }"   # 去尾 " and "

# 2) 两段式：rg 粗筛 -> jq 精确 select + project
rg -F -N -- "$primary" "$LOG" 2>/dev/null \
  | jq -c "${JQLIB}
${selects} | trunc_body(500) | project"
```

```bash
chmod +x .claude/skills/jsonl-log-analysis/scripts/filter-by.sh
```

- [ ] **Step 4: 运行冒烟验证通过**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: `=== result: 13 passed, 0 failed ===`。

- [ ] **Step 5: 提交**

```bash
git add .claude/skills/jsonl-log-analysis/scripts/filter-by.sh \
        .claude/skills/jsonl-log-analysis/tests/smoke-test.sh
git commit -m "feat(skill): filter-by.sh — two-stage rg/jq generic field filter"
```

---

## Task 5: `errors.sh` 错误与警告排查

**Files:**
- Create: `.claude/skills/jsonl-log-analysis/scripts/errors.sh`
- Modify: `tests/smoke-test.sh`

- [ ] **Step 1: 追加 errors 断言（先失败）**

```bash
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
```

- [ ] **Step 2: 运行冒烟验证失败**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: Task 5 的 4 条 FAIL。

- [ ] **Step 3: 实现 errors.sh**

写入 `scripts/errors.sh`：
```bash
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
    --target)  target="$2"; tgt_filter="select(.target==\"$2\") and "; shift 2;;
    *) echo "unknown arg: $1" >&2; exit 2;;
  esac
done
tgt_filter="${tgt_filter% and }"

# 命中 ERROR/WARN 的行号
mapfile -t NRS < <(rg -n '"level":"(ERROR|WARN)"' "$LOG" | cut -d: -f1)

for nr in "${NRS[@]}"; do
  start=$((nr - ctx)); [[ $start -lt 1 ]] && start=1
  end=$((nr + ctx))
  sed -n "${start},${end}p" "$LOG" \
    | jq -c "${JQLIB}
${tgt_filter}trunc_body(500) | project" 2>/dev/null
done
```

```bash
chmod +x .claude/skills/jsonl-log-analysis/scripts/errors.sh
```

- [ ] **Step 4: 运行冒烟验证通过**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: `=== result: 17 passed, 0 failed ===`。

- [ ] **Step 5: 提交**

```bash
git add .claude/skills/jsonl-log-analysis/scripts/errors.sh \
        .claude/skills/jsonl-log-analysis/tests/smoke-test.sh
git commit -m "feat(skill): errors.sh — ERROR/WARN extraction with context window"
```

---

## Task 6: `trace-flow.sh` 任务流跟踪

**Files:**
- Create: `.claude/skills/jsonl-log-analysis/scripts/trace-flow.sh`
- Modify: `tests/smoke-test.sh`

- [ ] **Step 1: 追加 trace-flow 断言（先失败）**

```bash
# --- Task 6: trace-flow.sh ---
tf="$("$SCRIPTS/trace-flow.sh" "$FIXTURE" --chapter-idx 0)"
assert_contains "trace-flow: chapter 0 shows bootstrap state" "$tf" 'bootstrap: state updated'
# 默认不含完整 body
assert_eq "trace-flow: default excludes body field" "1" \
  "$([ -z "$(printf '%s\n' "$tf" | jq -r '.fields.body // empty' 2>/dev/null)" ] && echo 1 || echo 0)"

# --with-body 出现截断 body
tfb="$("$SCRIPTS/trace-flow.sh" "$FIXTURE" --chapter-idx 0 --target 'elab_server::modules::translation::providers::openai_chat' --with-body)"
assert_eq "trace-flow: --with-body includes body field" "1" \
  "$([ -n "$(printf '%s\n' "$tfb" | jq -r '.fields.body // empty' 2>/dev/null)" ] && echo 1 || echo 0)"
```

- [ ] **Step 2: 运行冒烟验证失败**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: Task 6 的 2 条 FAIL。

- [ ] **Step 3: 实现 trace-flow.sh**

写入 `scripts/trace-flow.sh`：
```bash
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
```

```bash
chmod +x .claude/skills/jsonl-log-analysis/scripts/trace-flow.sh
```

- [ ] **Step 4: 运行冒烟验证通过**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: `=== result: 19 passed, 0 failed ===`。

- [ ] **Step 5: 提交**

```bash
git add .claude/skills/jsonl-log-analysis/scripts/trace-flow.sh \
        .claude/skills/jsonl-log-analysis/tests/smoke-test.sh
git commit -m "feat(skill): trace-flow.sh — task flow tracing by structured ids"
```

---

## Task 7: `body-drill.sh` body 取肉

**Files:**
- Create: `.claude/skills/jsonl-log-analysis/scripts/body-drill.sh`
- Modify: `tests/smoke-test.sh`

- [ ] **Step 1: 追加 body-drill 断言（先失败）**

```bash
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
```

- [ ] **Step 2: 运行冒烟验证失败**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: Task 7 的 4 条 FAIL。

- [ ] **Step 3: 实现 body-drill.sh**

写入 `scripts/body-drill.sh`：
```bash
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
  for p in "${arr[@]}"; do obj+="\"${p}\":(${p}),"; done
  obj="{${obj%,}}"
  proj="$obj"
else
  proj='{model, messages_count:(.messages|length), roles:[.messages[].role], schema_name:.response_format.json_schema.name}'
fi

src | jq "${JQLIB}
(.fields.body | safe_fromjson) | ${proj}"
```

```bash
chmod +x .claude/skills/jsonl-log-analysis/scripts/body-drill.sh
```

- [ ] **Step 4: 运行冒烟验证通过**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: `=== result: 23 passed, 0 failed ===`。

- [ ] **Step 5: 提交**

```bash
git add .claude/skills/jsonl-log-analysis/scripts/body-drill.sh \
        .claude/skills/jsonl-log-analysis/tests/smoke-test.sh
git commit -m "feat(skill): body-drill.sh — extract inner fields from LLM body via fromjson"
```

---

## Task 8: `SKILL.md` 调度手册

**Files:**
- Create: `.claude/skills/jsonl-log-analysis/SKILL.md`

- [ ] **Step 1: 写 SKILL.md**

写入 `.claude/skills/jsonl-log-analysis/SKILL.md`：
```markdown
---
name: jsonl-log-analysis
description: 分析本项目 tracing 输出的 JSONL 日志（*.log）。在排查翻译/LLM 调用/启动问题、查看 premium 翻译流程、按章节或任务 ID 过滤日志、或需要检查某次 LLM 请求/响应内容时使用。提供流式分析，绝不把整个大日志文件读入上下文。
---

# JSONL 日志分析

本 skill 用于分析本项目（elab-server）的结构化日志。日志为 JSONL，每行一个对象：
`{timestamp, level, fields:{message, ...}, target}`。少数 TRACE 行（`fields.body`）
含完整 LLM 请求/响应，单条可达 80K+，是文件体积主因。

## 何时使用

用户提到：分析/排查/查看 `*.log`、tracing 输出、premium 翻译日志、LLM 调用失败、
某章节/某段翻译流程，或给出一个 `.log` 文件路径时。

## 安全规则（强制）

1. **永远不要用 Read 读整个 `.log` 文件。** 始终通过 `scripts/*.sh` 或流式 `rg`/`jq -c`。
2. 所有脚本默认截断 `fields.body`（500 字符）。需要正文时用 `body-drill.sh` 的 `--path`
   精确取字段，或 `--full`（**先告知用户 token 影响**）。
3. `rg` 粗筛结果都经 `jq` 二次 `select` 校验，不轻信文本匹配。
4. 遇到未知 `fields.*` 字段，先 `overview.sh` 探查，不臆测字段含义。

## 字段契约

- `level`: TRACE | DEBUG | INFO | WARN | ERROR
- `fields.message`: 事件类型（必有）
- `fields.body`: 仅 LLM 行；字符串化 JSON，request 含 `{model, messages, response_format}`，
  response 含实际返回。用 `body-drill.sh` 经 `fromjson` 取值。
- 未来会新增 `task_id` / `chapter_id` 等结构化标识——用 `filter-by.sh --key <id> --val <v>`。

## 决策树

| 意图 | 脚本 |
|------|------|
| 这个日志里有什么 / 快速概览 | `scripts/overview.sh <log>` |
| 报错/异常排查（ERROR/WARN + 上下文） | `scripts/errors.sh <log> [--context N] [--target T]` |
| 追某章/某段/某任务的完整流程 | `scripts/trace-flow.sh <log> --chapter-idx N [--segment-idx M] [--field K=V]` |
| 按任意结构化 ID 字段过滤 | `scripts/filter-by.sh <log> --key K --val V [--val-type number\|string\|bool]` |
| 查某次 LLM 请求发了什么 / 收到什么 | `scripts/body-drill.sh <log> --message 'LLM chat request body' --path model,messages_count` |

所有脚本位于本 skill 的 `scripts/` 目录。参数细节见各脚本头部注释。
临时手拼需求见 `references/recipes.md`。

## 示例

```bash
LOG=server/tmp-dir/logs/premium-example-20260624-175444.log

# 概览
.cude/skills/jsonl-log-analysis/scripts/overview.sh "$LOG"

# 所有错误 + 2 行上下文
.cude/skills/jsonl-log-analysis/scripts/errors.sh "$LOG" --context 2

# 第 0 章的完整翻译流程
.cude/skills/jsonl-log-analysis/scripts/trace-flow.sh "$LOG" --chapter-idx 0

# 看第一条请求 body 的模型与消息数（不灌全文）
.cude/skills/jsonl-log-analysis/scripts/body-drill.sh "$LOG" \
  --message 'LLM chat request body' --path model,messages_count,roles
```
```

> 注：示例路径中 `.cude` 是占位笔误，Step 2 修正。

- [ ] **Step 2: 修正 SKILL.md 中的路径笔误**

将 SKILL.md 示例中所有 `.cude/skills` 替换为 `.claude/skills`（共 4 处）：
```bash
sed -i '' 's#\.cude/skills#.claude/skills#g' .claude/skills/jsonl-log-analysis/SKILL.md
```

- [ ] **Step 3: 校验 SKILL.md frontmatter 与脚本名一致**

Run:
```bash
test -f .claude/skills/jsonl-log-analysis/SKILL.md && \
rg -n 'overview\.sh|errors\.sh|trace-flow\.sh|filter-by\.sh|body-drill\.sh' \
  .claude/skills/jsonl-log-analysis/SKILL.md | wc -l
```
Expected: 输出 ≥ 5（每个脚本都出现在决策树/示例）。

- [ ] **Step 4: 提交**

```bash
git add .claude/skills/jsonl-log-analysis/SKILL.md
git commit -m "feat(skill): SKILL.md dispatcher — decision tree + safety rules"
```

---

## Task 9: `references/recipes.md` 配方速查

**Files:**
- Modify: `.claude/skills/jsonl-log-analysis/references/recipes.md`

- [ ] **Step 1: 写 recipes.md**

将 `references/recipes.md` 全文替换为：
```markdown
# jq/rg 配方速查

脚本未覆盖的边角场景，可用以下原语临时手拼。**所有配方都应配合 `| head` 与 body 截断使用。**

## 基础

```bash
# 按级别抽行（流式）
jq -c 'select(.level=="ERROR")' app.log

# 统计 message 频次
jq -r '.fields.message' app.log | sort | uniq -c | sort -rn | head

# 时间区间过滤
jq -c 'select(.timestamp >= "2026-06-24T18:00" and .timestamp < "2026-06-24T18:05")' app.log
```

## body 截断（不灌入大正文）

```bash
# 截断所有 body 到 200 字符后输出
jq -c '(.fields.body // "") |= (if length>200 then .[0:200]+"...[truncated]" else . end)' app.log
```

## fromjson 钻取 body 内层字段

```bash
# 取所有请求的 model 名（去重）
jq -r 'select(.fields.message=="LLM chat request body")
       | (.fields.body | fromjson).model' app.log | sort -u

# 统计每次请求的 token 上限
jq -r 'select(.fields.message=="LLM chat request body")
       | (.fields.body | fromjson).max_tokens' app.log
```

## 两段式过滤（rg 粗筛 → jq 精校）

```bash
# rg 先定位含 chapter_id 3 的行，jq 精确校验
rg -F '"chapter_id":3' app.log | jq -c 'select(.fields.chapter_id==3)'

# 防假阳性：rg 命中后必须 jq select 二次确认（值类型要对）
rg -F '"segment_idx":2' app.log | jq -c 'select(.fields.segment_idx==2) | {message:.fields.message, target}'
```

## 注意

- `fromjson` 失败会报错；生产用 `try (fromjson) catch null`。
- `rg -F` 用固定字符串，避免值中的正则元字符误匹配。
- 任何输出先 `| head -n 50` 限制行数，再看是否需要深入。
```

- [ ] **Step 2: 提交**

```bash
git add .claude/skills/jsonl-log-analysis/references/recipes.md
git commit -m "docs(skill): jq/rg recipe cheat sheet"
```

---

## Task 10: 全量冒烟 + 验证收尾

**Files:**
- 无修改，仅验证

- [ ] **Step 1: 跑全量冒烟测试**

Run: `bash .claude/skills/jsonl-log-analysis/tests/smoke-test.sh`
Expected: `=== result: 23 passed, 0 failed ===`，退出码 0。

- [ ] **Step 2: 端到端人工验证（4 个场景各跑一次，确认输出合理）**

```bash
LOG="$PWD/server/tmp-dir/logs/premium-example-20260624-175444.log"
S=.claude/skills/jsonl-log-analysis/scripts

# 场景1 概览：DEBUG 应为 73
"$S/overview.sh" "$LOG" | grep DEBUG

# 场景2 错误：应含 524 status
"$S/errors.sh" "$LOG" | grep -o 'status":"[^"]*' | head

# 场景3 跟踪：第0章流程
"$S/trace-flow.sh" "$LOG" --chapter-idx 0 | head

# 场景4 body取肉：模型名
"$S/body-drill.sh" "$LOG" --message 'LLM chat request body' --path model
```
Expected: DEBUG 计数 73；status 含 `524`；trace 输出多行 bootstrap 事件；model 为 `doubao-seed-2-0-lite-260428`。

- [ ] **Step 3: 确认 SKILL.md 无路径笔误**

Run: `rg -n '\.cude' .claude/skills/jsonl-log-analysis/ || echo "clean"`
Expected: `clean`。

- [ ] **Step 4: 确认依赖工具可用（文档化前置条件）**

Run: `command -v jq && command -v rg && command -v awk && command -v sed`
Expected: 四个工具路径都输出。

- [ ] **Step 5: 最终提交（若有清理改动）**

```bash
git status --short .claude/skills/jsonl-log-analysis/
# 若有未提交改动：
git add .claude/skills/jsonl-log-analysis/
git commit -m "chore(skill): finalize jsonl-log-analysis skill"
```
```
（若 Step 5 显示无可提交，则跳过，工作已完成。）
```

---

## 自审记录（计划作者执行）

- **Spec 覆盖**：spec §4.1 lib.jq → Task 2；§4.2 五脚本 → Task 3-7；§4.3 SKILL.md → Task 8；§4.4 recipes → Task 9；§5 数据流体现在各脚本两段式实现；§6 错误处理（safe_fromjson/空结果/前置检查）分布在各脚本；§7 测试 → smoke-test.sh 全程。无遗漏。
- **占位符扫描**：Task 8 Step 1 故意留 `.cude` 笔误并在 Step 2 修正，已明示，非占位。其余无 TBD/TODO。
- **类型/命名一致**：`trunc_body` / `project` / `project_with_body` / `safe_fromjson` 在 lib 与各脚本调用一致；脚本名与 SKILL.md 决策树一致；`--key/--val/--val-type`（filter-by）与 `--field K=V`（trace-flow）语义区分明确。
