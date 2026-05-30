# Translation Jobs Retry 收敛与字段规范化

日期: 2026-05-30

## 目标

解决刚完成的 target-list-redesign 实施后遗留的 4 个问题：

1. retry 不收敛 — retranslate 重试时重跑全部目标，成本放大
2. 进度起点不一致 — prefetch 从历史值延续，retranslate 从 0 开始
3. error_code 字段空有其名 — 关键失败点没有结构化错误码
4. 命名不一致 — chapter_idx / chapter_index 并存

## 设计原则

1. workset_json 仅表达"当前待处理目标集"，由 job_kind 解释元素类型
2. attempt_* 明确是"本轮执行"进度，每轮 retry 从 0 开始
3. retry 收敛通过原地替换 workset_json 实现（C 方案）
4. 所有字段重命名一次到位，不再反复迁移

## 字段重命名

单次迁移，5 条 `ALTER TABLE RENAME COLUMN`，无回填（无线上数据）。

| 旧名 | 新名 | 类型 | 语义 |
|------|------|------|------|
| `target_ids_json` | `workset_json` | TEXT NOT NULL DEFAULT '[]' | 当前 attempt 待处理目标集 |
| `progress_total` | `attempt_total` | INTEGER NOT NULL DEFAULT 0 | 当前 attempt 目标总数 |
| `progress_done` | `attempt_done` | INTEGER NOT NULL DEFAULT 0 | 当前 attempt 已完成数 |
| `error_code` | `last_error_code` | TEXT NULL | 结构化错误码 |
| `error_message` | `last_error_message` | TEXT NULL | 人可读错误信息 |

旧字段 `start_idx`/`end_idx`/`progress` 本轮保留不动，后续独立迁移清理。

## workset_json 结构

纯 JSON 字符串数组：

```json
["ch_01", "ch_02"]
```

规范：
- 必须是 JSON string array
- 元素非空字符串
- 去重后非空
- 长度上限 1000
- `job_kind=prefetch_chapters` 时元素是 chapter_id
- `job_kind=retranslate_sections` 时元素是 section_id
- 禁止嵌套对象、禁止 schema_version 字段、禁止 target_type 字段

## job_kind 重命名

`prefetch_chapter_range` → `prefetch_chapters`（无线上数据，直接改）

最终枚举：
- `prefetch_chapters`：workset_json 存储 chapter_id 列表
- `retranslate_sections`：workset_json 存储 section_id 列表

## 进度语义

`attempt_total` / `attempt_done` 是"当前 attempt"进度，不是跨生命周期累计。

规则：
- 创建任务时：`attempt_total = workset_json.items.len()`，`attempt_done = 0`
- 每轮 retry 开始时：`attempt_done` 重置为 0
- 对外进度比例：`progress = attempt_done / attempt_total`（API 层计算）
- prefetch 和 retranslate 路径行为一致

## Retry 收敛

attempt 结束时收集 `failed_ids` 集合，根据以下规则决定：

| 条件 | 动作 |
|------|------|
| `failed_ids` 为空 | `status = done` |
| `failed_ids` 非空 且 `retry_count < max_retries` | 原子更新：`workset_json = failed_ids`，`attempt_total = len(failed_ids)`，`attempt_done = 0`，`retry_count += 1`，`status = retrying` |
| `failed_ids` 非空 且 `retry_count >= max_retries` | `status = failed` |
| join error 等无法定位失败目标 | `failed_ids = 当前 workset 全量`（保守策略，禁止丢弃目标导致假收敛） |

收敛保证：每轮 retry 的 workset_json 严格是上轮失败子集（或全量），不会放大。

## error_code 规范

| code | 触发场景 |
|------|---------|
| `invalid_workset_json` | workset 解析失败（非 JSON 数组、元素非字符串等） |
| `unknown_job_kind` | job_kind 不在允许值中 |
| `target_not_found` | workset 中的 ID 在数据库不存在 |
| `target_not_active` | section 任务中目标 section 非 active |
| `target_not_in_novel` | 目标不属于 novel_id |
| `provider_request_failed` | LLM provider 调用失败 |
| `worker_task_join_error` | tokio task join panic |
| `retry_exhausted` | 重试耗尽最终失败（写入 finalize 时） |

规则：
- `last_error_code` 机器友好，用于自动化观测和告警
- `last_error_message` 人可读，用于排障
- 禁止在错误字段中写入控制信息

## API 契约

### 请求参数（不变）

- `POST /translation/prefetch`：仍接受 `chapter_start_index` / `chapter_end_index` 范围
- `POST /translation/retranslate`：仍接受 `section_ids` / `chapter_id`

### 响应增强

`GET /translation/jobs/{id}` 返回新增字段：

```json
{
  "job_id": "tj_xxx",
  "status": "retrying",
  "progress": 0.6,
  "attempt_total": 5,
  "attempt_done": 3,
  "retry_count": 1,
  "max_retries": 3,
  "last_error_code": "provider_request_failed",
  "last_error_message": "OpenAI API timeout after 30s",
  "created_at": 1748563200,
  "updated_at": 1748563600
}
```

## 数据库迁移

单文件迁移（无回填，无 CHECK）：

```sql
-- Rename fields for retry convergence and clarity
ALTER TABLE translation_jobs RENAME COLUMN target_ids_json TO workset_json;
ALTER TABLE translation_jobs RENAME COLUMN progress_total TO attempt_total;
ALTER TABLE translation_jobs RENAME COLUMN progress_done TO attempt_done;
ALTER TABLE translation_jobs RENAME COLUMN error_code TO last_error_code;
ALTER TABLE translation_jobs RENAME COLUMN error_message TO last_error_message;
```

## 应用层校验清单

1. workset_json 是合法 JSON 数组
2. 所有元素是非空字符串
3. 去重后长度 > 0，且 ≤ 1000
4. 所有目标 ID 在数据库存在
5. 所有目标归属 novel_id
6. section 任务要求目标 section 当前 active
7. attempt_done 在 [0, attempt_total]
8. job_kind 在允许值集合中

## 命名统一（P2）

排查所有 `chapter_idx` 残留，统一为 `chapter_index_in_novel` 或其他显式命名。范围：
- models.rs 中的 DTO 字段
- handlers.rs 中的局部变量
- 数据库 `reading_progress.chapter_idx` 保留不动（独立迁移）

## 非目标

1. 旧字段 start_idx/end_idx/progress 的清理（后续独立迁移）
2. 跨生命周期累计进度（当前不需要）
3. workset_json 结构升级机制（无 schema_version，需要时再加）
4. targets 拆子表

## 验收标准

1. retry 时 workset_json 收敛为失败子集，成本不再放大
2. prefetch 和 retranslate 的 attempt_done 每轮都从 0 开始
3. 所有关键失败点写入 last_error_code 结构化错误码
4. API 响应包含 attempt_total/attempt_done/last_error_code/last_error_message
5. 全链路无 chapter_idx 裸命名新增
6. cargo build 零错误，cargo test 全通过
