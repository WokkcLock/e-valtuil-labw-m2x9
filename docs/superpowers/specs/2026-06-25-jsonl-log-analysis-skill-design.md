# JSONL 日志分析 Skill 设计文档

日期：2026-06-25
作者：哈雷酱（傲娇大小姐工程师）+ wizl
状态：已批准，待实施

## 1. 背景与目标

本项目后端使用 `tracing` 输出结构化日志，落盘为 JSONL 格式（每行一个 JSON 对象）。典型示例：`server/tmp-dir/logs/premium-example-20260624-175444.log`（996K，109 行）。

**痛点**：日志文件体积主要来自少数几条 TRACE 行（`LLM chat request body` / `response text`），单条可达 80K+（内含完整 LLM prompt 与 json_schema）。直接用 `Read` 整文件读入会把这些巨型 payload 灌进上下文，造成 token 浪费与分析失焦。

**目标**：构建一个**本项目专用**的 Claude Code skill，提供流式、结构化的日志分析能力——在不把整个日志文件读入上下文的前提下，完成概览、错误排查、任务流跟踪、按 ID 过滤、以及从 body 中按路径"取肉"。

**适用范围**：本项目所有日志（当前 premium 翻译日志 + 未来新增日志），只要遵循同一 JSONL schema 即可，不绑定具体业务字段名。

## 2. 日志格式契约（skill 假设）

每行一个 JSON 对象，schema：

```jsonc
{
  "timestamp": "2026-06-24T17:54:44.723495Z",  // ISO8601 UTC
  "level": "INFO",                              // TRACE|DEBUG|INFO|WARN|ERROR
  "fields": {
    "message": "bootstrap: state updated",      // 事件类型，必有
    "...": "任意结构化键值",                      // 如 chapter_idx/segment_id/task_id/body...
    "body": "{...}"                             // 仅 LLM 请求/响应行：字符串化的嵌套 JSON
  },
  "target": "elab_server::modules::translation::premium::bootstrap::bootstrap_agent"
}
```

**已知事件词汇表**（参考，非穷举；skill 不写死）：
- bootstrap 链：`bootstrap: processing section` / `running section` / `LLM response received` / `state updated` / `chapter split into segments` / `chapter complete`
- LLM 调用：`LLM chat request sending` / `LLM chat request body` / `LLM chat response received` / `LLM chat response text` / `LLM chat API error response`
- 失败：`translate segment failed`

**body 内层结构**（`fields.body` 经 `fromjson` 后）：
- request：`{model, messages[role,content], temperature, max_tokens, response_format}`——其中 `messages`（prompt 正文）与 `response_format.json_schema`（schema）是体积大头。
- response text：LLM 实际返回内容，同样可能很大。

## 3. 设计原则

1. **永不整文件读入**：所有操作走流式管线（`rg` / `jq -c` 逐行），禁止 `Read` 整个 `.log` 文件。
2. **两段式过滤**（核心策略）：`rg` 按文本字面值粗筛（极快，跳过巨型 body 行）→ `jq` 对命中行做结构化 `select` 精确校验 + 投影。rg 的假阳性由 jq 二次校验兜底。
3. **默认截断 body**：任何通用配方默认把 `fields.body` 截断到阈值（默认 500 字符），除非显式调用 body-drill 并指定路径。
4. **字段名不写死**：通用过滤与跟踪原语以参数形式接收字段名（`--key chapter_id --val 3`），适配未来新增的结构化标识（task_id、chapter_id 等）。
5. **共享 jq 库 + 薄场景脚本**：截断/投影/钻取逻辑集中到 `lib.jq`，场景脚本只做参数组装与调用，避免重复。

## 4. 架构

```
.claude/skills/jsonl-log-analysis/
├── SKILL.md                  # 调度手册：决策树、何时用哪个脚本、安全规则、字段契约
├── scripts/
│   ├── lib.jq                # 共享 jq 函数库
│   ├── overview.sh           # 总览/概要
│   ├── errors.sh             # 错误与警告排查
│   ├── trace-flow.sh         # 单条任务流跟踪
│   ├── filter-by.sh          # 通用 ID 字段过滤
│   └── body-drill.sh         # body 取肉（fromjson + 路径投影）
└── references/
    └── recipes.md            # jq/rg 配方速查（供临时手拼）
```

### 4.1 `lib.jq`（共享函数库）

提供以下 jq 函数（具体加载方式——jq 模块系统或脚本拼接——在实施时确定，统一封装在 `lib.jq` 内）：

- `safe_fromjson`：对字符串执行 `fromjson`，解析失败返回 `null` 而非报错。
- `truncate_body(maxlen)`：当 `.fields.body` 存在且长度超过 `maxlen` 时，截断并追加 `...[truncated N chars]` 标记。
- `project`：投影出轻量行视图 `{timestamp, level, target, message: .fields.message, fields: (.fields | del(.body))}`——默认丢弃 body。
- `drill(path_expr)`：对 `.fields.body` 执行 `safe_fromjson` 后，按 `path_expr` 取值（如 `model`、`messages | map(.role)`、`response_format.json_schema.name`）。
- `compact`：对任意字段值，超过阈值（默认 200 字符）的字符串截断。

### 4.2 场景脚本

所有脚本签名约定：`<script>.sh <logfile> [filters...] [options]`，输出均为**已截断、已投影**的 JSONL（或聚合计数）。

#### overview.sh
- 统计：按 `level` 计数、按 `target` 计数（top N）、按 `fields.message` 计数（top N）
- 时间跨度：首行/末行 timestamp 差值
- 大行识别：列出字符数超过阈值（如 10K）的行号 + message + 大小，提示这些是 body 行
- 用途：第一次拿到日志时的"里面有什么"快速扫描

#### errors.sh
- 默认抽取 `level ∈ {ERROR, WARN}` 的行
- `--context N`：附带同 target / 时间窗内的前后 N 行上下文（同样截断 body）
- `--target <t>`：限定 target
- 输出：时间序的错误清单 + 关联上下文

#### trace-flow.sh
- 按结构化标识过滤（`--chapter-idx 0`、`--segment-idx 2` 或任意 `--field key=val`），按时序输出该任务相关的所有事件
- 默认 project 视图（不含 body）；`--with-body` 才带截断 body
- 用途：还原某章/某段从 bootstrap 到完成的完整链路

#### filter-by.sh（通用过滤原语）
- 两段式：`rg '"<key>":<valJson>'` 粗筛 → `jq -c "select(.fields.<key>==<val>)"` 精确校验
- 参数：`--key <field> --val <value> [--val-type string|number|bool]`
- 支持组合（多个 `--key/--val` AND 条件）
- 这是未来新增 task_id/chapter_id 等标识后的首选过滤入口，字段名完全参数化

#### body-drill.sh（body 取肉）
- `--message <pattern>` 或 `--line <N>` 选定目标 body 行
- `--path <expr>[,<expr>...]`：fromjson 后按 jq 路径取值，多个路径输出为对象
- `--full`：绕过截断，输出完整 body（仅在明确需要全文时使用，并在 SKILL.md 标注风险）
- 默认安全投影示例：request body 取 `{model, messages_count:(.messages|length), roles:[.messages[].role], response_schema_name:.response_format.json_schema.name}`
- 用途：检查某次 LLM 调用实际发了什么 prompt（摘要层面）/ 收到什么响应，而不灌入全文

### 4.3 SKILL.md（调度手册）

内容大纲：
1. **何时触发**：用户提到分析/排查/查看 elab 项目日志（含路径形如 `.../logs/*.log`、`.log` 文件、tracing 输出）
2. **字段契约**：第 2 节的 schema 摘要
3. **决策树**：
   - 想知道日志里有什么 → `overview.sh`
   - 报错/异常排查 → `errors.sh`
   - 追某章/某段/某任务 → `trace-flow.sh`（或 `filter-by.sh`）
   - 按 ID 字段过滤 → `filter-by.sh`
   - 想看某次 LLM 调用的 prompt/响应 → `body-drill.sh`
4. **安全规则**（强制）：
   - 禁止 `Read` 整个 `.log` 文件；必须走脚本/流式管线
   - 任何输出默认截断 body；`--full` 仅在用户明确要求全文时使用，且本小姐应先提示 token 影响
   - rg 粗筛结果必须经 jq 二次 `select` 校验
   - 未知的 `fields.*` 字段先 `overview` 探查，不臆测
5. **临时手拼**：指向 `references/recipes.md` 的 jq/rg 配方

### 4.4 references/recipes.md

收录常用 jq/rg 原语，供 Claude 在脚本不覆盖的边角场景临时拼装：
- 按 level 抽行：`jq -c 'select(.level=="ERROR")'`
- 截断所有长字符串字段的通用 jq 模板
- fromjson 钻取 body 路径的写法
- rg + jq 两段式过滤模板
- 统计 message 频次：`jq -r '.fields.message' | sort | uniq -c | sort -rn`

## 5. 数据流

```
.log 文件
   │
   ├── overview.sh   →  jq 聚合  →  统计文本（level/target/message 计数 + 时间跨度 + 大行清单）
   │
   ├── errors.sh     →  rg level 粗筛 → jq select ERROR/WARN + 上下文 → 截断 JSONL
   │
   ├── trace-flow.sh →  jq select(.fields.<id>==v) 时序 → project(去 body) → JSONL
   │
   ├── filter-by.sh  →  rg '"key":val' → jq select 精确校验 → project → JSONL
   │
   └── body-drill.sh →  jq select(目标行) → fromjson → 路径投影（带截断） → JSON
```

所有路径均**流式逐行**处理，内存与上下文占用与命中行数（而非文件大小）成正比。

## 6. 错误处理

- **非法 JSONL 行**：jq 默认跳过解析失败的行（`-R 'fromjson? // empty'`），不中断管线。
- **body fromjson 失败**：`safe_fromjson` 返回 `null`，`drill` 输出 `null` 并附原 body 截断预览，不报错。
- **过滤字段不存在**：`select(.fields.x==v)` 静默不匹配；脚本输出空结果时打印提示 `no matching lines for <key>=<val>`。
- **文件不存在/为空**：脚本前置检查，输出友好错误信息并以非零码退出。
- **rg 未安装**：fallback 为纯 jq 过滤（在 SKILL.md 注明 rg 为推荐依赖，缺失时降级）。

## 7. 测试策略

- 测试夹具：`server/tmp-dir/logs/premium-example-20260624-175444.log`（已知内容）
- 验证项（手工 `bash` 跑脚本核对输出）：
  1. `overview.sh` 的 level 计数与 `rg -o '"level":"[A-Z]+"' | uniq -c` 一致（DEBUG×73 / TRACE×24 / ERROR×4 / INFO×4 / WARN×4）
  2. `errors.sh` 抽出的 ERROR/WARN 行数 = 8，且包含 `translate segment failed` / `LLM chat API error response`
  3. `filter-by.sh --key chapter_idx --val 0 --val-type number` 能命中 `bootstrap: state updated` 行
  4. `body-drill.sh` 对 request body 取出 `model == "doubao-seed-2-0-lite-260428"`、`messages_count == 2`、`roles == ["system","user"]`
  5. 默认输出在任何配方下都不出现完整 80K body（用 `wc -c` 验证单行输出 < 阈值）
- 验证记录：实施时在脚本目录附带一个 `smoke-test.sh`（可选）跑上述断言。

## 8. 范围之外（YAGNI）

- 不做日志实时 tail / 监听（一次分析一个已落盘文件即可）
- 不做跨文件聚合（单文件流式足够；多文件由用户逐个跑或自行 `cat`）
- 不做可视化（已有 logdy/lnav 覆盖可视化场景，本 skill 聚焦"不读全文的结构化提取"）
- 不内置任何具体业务字段名常量（全部参数化）
- 不写 Rust/二进制工具，纯 shell + jq + rg
