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

## 依赖

本 skill 依赖 `jq`（≥1.6）与 `ripgrep`（`rg`）、`awk`、`sed`。
- `rg` 未安装时 `filter-by.sh` / `errors.sh` 会静默失败。安装：`brew install ripgrep`。
- 缺 `rg` 时可降级为纯 `jq` 配方（见 `references/recipes.md`），但会失去两段式过滤的速度优势。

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
.claude/skills/jsonl-log-analysis/scripts/overview.sh "$LOG"

# 所有错误 + 2 行上下文
.claude/skills/jsonl-log-analysis/scripts/errors.sh "$LOG" --context 2

# 第 0 章的完整翻译流程
.claude/skills/jsonl-log-analysis/scripts/trace-flow.sh "$LOG" --chapter-idx 0

# 看第一条请求 body 的模型与消息数（不灌全文）
.claude/skills/jsonl-log-analysis/scripts/body-drill.sh "$LOG" \
  --message 'LLM chat request body' --path model,messages_count,roles
```
