# Translation Jobs Target List Redesign

日期: 2026-05-30

## 目标

重构翻译任务模型，解决当前 `retranslate` 语义混乱问题：

1. `retranslate` 不再依赖 chapter 范围字段（如 `start_idx/end_idx`）
2. 任务目标不再从 `error_message` 反解析
3. 任务目标改为显式 ID 列表（纯列表）
4. 彻底避免 `idx` 这类歧义命名
5. SQLite 层不使用强约束（不使用 CHECK/复杂约束），所有校验下沉到应用层

## 背景问题

当前实现存在两个核心问题：

1. `retranslate` 实际目标是 section 集合，但任务结构主要围绕 chapter 范围（`start_idx/end_idx`）
2. `retranslate` 目标集合被编码在 `error_message`（例如 `retranslate:s_1,s_2`），控制信息与错误信息混合

这导致：

- 任务语义不清晰
- 状态/错误字段职责混乱
- 重试和调试逻辑容易出现歧义

## 设计原则

1. 一个任务只通过显式字段描述“翻译目标”
2. `error_message` 仅用于错误描述
3. 任务执行逻辑只依赖“目标 ID 列表”，不做隐式推断
4. 命名必须体现层级含义（chapter/section）
5. 数据库尽量轻约束，完整性由应用层保障

## 数据模型（单表方案）

保留单表 `translation_jobs`，新增字段，逐步淘汰旧字段。

### `translation_jobs` 字段定义

- `id`: 任务 ID
- `user_id`: 任务所属用户
- `novel_id`: 任务所属小说
- `job_kind`: 任务类型（字符串）
- `target_ids_json`: 目标 ID 列表（JSON 数组字符串）
- `progress_total`: 目标总数（整型）
- `progress_done`: 已处理目标数（整型）
- `status`: 任务状态（`queued|running|retrying|done|failed|cancelled`）
- `retry_count`: 已重试次数
- `max_retries`: 最大重试次数
- `error_code`: 错误码（可空）
- `error_message`: 错误信息（可空）
- `created_at`: 创建时间
- `updated_at`: 更新时间

### `job_kind` 枚举语义

- `prefetch_chapter_range`: 章节预翻译任务
  - `target_ids_json` 内部元素必须是 `chapter_id` 列表
- `retranslate_sections`: section 重翻译任务
  - `target_ids_json` 内部元素必须是 `section_id` 列表

说明：

- 采用“同一个 `target_ids_json` 字段 + `job_kind` 区分类型”的结构
- 不再为 retranslate 复用 chapter 范围语义

## 字段语义约束（由应用层实现）

### `target_ids_json`

- 必须是 JSON 数组
- 元素必须是非空字符串
- 元素必须去重
- 数组长度必须 > 0
- 建议设置上限（例如 500 或 1000）防止超大任务

### `job_kind=prefetch_chapter_range`

应用层校验：

- `target_ids_json` 中每个 ID 必须在 `chapters` 存在
- 每个 chapter 必须属于 `novel_id`

### `job_kind=retranslate_sections`

应用层校验：

- `target_ids_json` 中每个 ID 必须在 `chapter_sections` 存在
- 每个 section 必须属于 `novel_id`
- 每个 section 必须是 `status=active`

### `progress_total/progress_done`

- 创建任务时：`progress_total = target_ids_json.length`
- 创建任务时：`progress_done = 0`
- 运行中：`0 <= progress_done <= progress_total`
- 对外进度比例：`progress = progress_done / progress_total`

### `error_message`

- 仅写错误信息
- 禁止写入控制信息（例如 `retranslate:s_1,s_2`）

## API 契约

## `POST /api/v1/translation/prefetch`

请求体（维持“范围输入”，但服务端要先展开为 chapter_id 列表再落库）：

```json
{
  "novel_id": "n_xxx",
  "chapter_start_index": 0,
  "chapter_end_index": 2,
  "model": "gpt-4.1-mini"
}
```

服务端行为：

1. 根据 `chapter_start_index/chapter_end_index` 查询章节
2. 转换为 `chapter_id[]`
3. 创建 `job_kind=prefetch_chapter_range` 任务
4. `target_ids_json` 保存 chapter_id 列表

## `POST /api/v1/translation/retranslate`

请求体：

```json
{
  "novel_id": "n_xxx",
  "section_ids": ["s_1", "s_2"]
}
```

服务端行为：

1. 去重、去空白
2. 校验 section 归属与 active 状态
3. 失效命中 section 的缓存
4. 创建 `job_kind=retranslate_sections` 任务
5. `target_ids_json` 保存 section_id 列表

## `GET /api/v1/translation/jobs/{job_id}`

返回：

- `job_id`
- `status`
- `progress`（由 `progress_done/progress_total` 计算）
- `retry_count`
- `max_retries`
- `error_code`
- `error_message`

## Worker 执行逻辑

worker 不再按 chapter 范围推断目标，统一按 `target_ids_json` 执行。

### 通用步骤

1. claim 一个 `queued/retrying` 任务
2. 解析 `target_ids_json`（JSON -> Vec<String>）
3. 根据 `job_kind` 走不同执行路径
4. 每完成一个目标更新 `progress_done`
5. 按失败数和重试次数决定 `done/retrying/failed`

### `prefetch_chapter_range`

- `target_ids_json` 是 chapter_id 列表
- 对每个 chapter_id：查询 active sections 并翻译
- `progress_done` 以 chapter 为单位递增

### `retranslate_sections`

- `target_ids_json` 是 section_id 列表
- 仅翻译这些 section
- `progress_done` 以 section 为单位递增

说明：

- 两种任务的进度单位不同（chapter vs section）是允许的，由 `job_kind` 定义
- 如果后续希望统一进度单位，可改为“都按 section 计数”，但本方案不强制

## 迁移方案

## 数据库迁移

新增字段：

- `job_kind` TEXT
- `target_ids_json` TEXT
- `progress_total` INTEGER
- `progress_done` INTEGER
- `error_code` TEXT NULL

保留旧字段（过渡期可读）：

- `start_idx`
- `end_idx`

目标：代码切换完成后，再做二次迁移删除旧字段。

注意：

- SQLite 不增加 CHECK
- 不在 DB 层约束 `job_kind` 枚举值
- 不在 DB 层校验 JSON 结构

## 旧数据兼容

对于历史任务：

- 若 `status` 已终态（`done/failed/cancelled`），可保持不动
- 若存在运行中任务，建议发布前清空或统一回滚为 `queued` 后重新入队
- 移除 `error_message` 解析重翻范围逻辑后，旧的 `retranslate:*` 历史内容仅作为普通文本保留

## 应用层校验职责清单

必须在应用层实现以下校验：

1. `job_kind` 是否在允许值中
2. `target_ids_json` 是否是合法 JSON 数组
3. `target_ids_json` 元素是否都是非空字符串
4. 元素数量是否在上限内
5. 目标 ID 是否存在、是否归属 `novel_id`
6. `retranslate_sections` 时 section 是否 active
7. `progress_done/progress_total` 的边界关系

## 命名规范（避免 idx 歧义）

请求和响应中的数字索引字段统一采用显式命名：

- `chapter_start_index`
- `chapter_end_index`
- `chapter_index_in_novel`
- `section_index_in_chapter`

禁止新增裸字段名 `idx`。

## 非目标

本次重构不包括：

1. 任务拆表（仍保持单表）
2. 在 SQLite 上增加复杂约束
3. 引入章节/section 细化自动策略
4. glossary 更新自动触发全量重翻

## 验收标准

1. `retranslate` 创建的任务不再写 `error_message=retranslate:*`
2. worker 不再从 `error_message` 解析任何目标信息
3. `retranslate` 任务执行仅依赖 `target_ids_json` 的 section_id 列表
4. `prefetch` 任务执行仅依赖 `target_ids_json` 的 chapter_id 列表
5. 任意失败可通过 `error_code/error_message` 追踪，不影响目标语义
6. 全链路无 `idx` 歧义命名新增
