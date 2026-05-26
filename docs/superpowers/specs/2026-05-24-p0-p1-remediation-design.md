# P0+P1 完整修复设计规格

> 日期：2026-05-24
> 状态：待审核
> 范围：阶段 A（P0 安全+翻译骨架）、阶段 B（P1 翻译引擎）、阶段 C（P1 前端体验）
> 基线文档：`docs/review-remediation-plan.md` v1

## 1. 目标

将当前项目从"可运行雏形"推进到"翻译闭环 + 安全达标 + 前后端一致"状态，为后续测试补齐（P2）打好基础。

## 2. 总体架构

三个里程碑按依赖顺序推进：

```
M1: 安全基线 + 翻译API骨架 (P0)
 └──→ M2: 翻译引擎完善 (P1 后端)
       └──→ M3: 前端体验对齐 (P1 前端)
```

M3 中部分任务与 M2 无依赖关系，可在 M2 完成前并行启动。

## 3. 里程碑 M1：安全基线 + 翻译 API 骨架（P0）

### 3.1 CORS 收紧

**文件：** `server/src/app.rs`

**改动：**
- 从 `Config` 中读取 `APP_BASE_URL` 环境变量
- 解析为 `AllowOrigin::exact()` 或 `AllowOrigin::list()`
- 移除 `allow_origin(Any)`
- 开发模式下可通过 `APP_CORS_ALLOW_ANY=true` 回退到 `Any`（仅用于本地调试）

**验收：**
- 非 `APP_CORS_ALLOW_ANY` 模式下，跨域请求被浏览器拒绝
- `APP_BASE_URL` 对应的源可正常访问

### 3.2 限流中间件

**新增文件：** `server/src/middleware/rate_limit.rs`
**修改文件：** `server/src/app.rs`、`server/src/middleware/mod.rs`

**设计：**
- 基于 IP 地址 + 接口分组维度的令牌桶限流
- 使用 `tower::ServiceBuilder` 组合为 Axum layer
- 接口分组：
  - `auth`：登录、验证码发送（使用 `RATE_LIMIT_LOGIN_PER_MIN`）
  - `upload`：文件上传（使用 `RATE_LIMIT_UPLOAD_PER_MIN`）
  - `translate`：instant/prefetch/retranslate（使用 `RATE_LIMIT_TRANSLATE_PER_MIN`）
- 超限返回 `429 Too Many Requests`，响应体 `{ code: 42900, message: "rate limit exceeded" }`
- 内存中用 `DashMap<IpGroupKey, TokenBucket>` 存储，无需外部依赖

**验收：**
- 超过阈值的请求返回 429
- 正常请求不受影响
- 不同 IP 独立计数

### 3.3 注册安全增强

**文件：** `server/src/modules/auth/handlers.rs`、`server/src/config.rs`

**改动：**
- 新增 `SMTP_CONFIGURED` 计算属性：检查 `SMTP_HOST/USER/PASSWORD` 是否全部非空
- 当 `AUTH_REGISTRATION_ENABLED=true` 且 `SMTP_CONFIGURED=false` 时：
  - `/auth/register` 返回 `503 Service Unavailable`，message 明确提示"邮件服务未配置"
  - `/auth/send-verification` 同理
- 移除生产模式下日志明文输出验证码的行为（仅 `DEBUG=true` 时输出）
- 新增公开配置接口 `GET /auth/public-config`（无需鉴权），返回 `{ registration_enabled: bool }`

**验收：**
- SMTP 缺失 + 注册开启时，注册接口返回 503 而非假成功
- `GET /auth/public-config` 返回正确的注册开关状态

### 3.4 翻译路由骨架

**文件：** `server/src/modules/translation/routes.rs`、`handlers.rs`、`models.rs`

**新增路由：**

| 方法 | 路径 | 功能 |
|---|---|---|
| POST | `/translation/prefetch` | 创建预翻译任务，返回 job_id |
| POST | `/translation/retranslate` | 按目标 segment key 失效 + 重译 |
| GET | `/translation/jobs/{job_id}` | 查询任务状态 |
| GET | `/translation/glossary` | 获取术语表列表 |
| POST | `/translation/glossary` | 添加术语 |
| PUT | `/translation/glossary/{id}` | 更新术语 |
| DELETE | `/translation/glossary/{id}` | 删除术语 |

**新增模型：**
- `PrefetchRequest`：`{ novel_id, chapter_range, target_lang, model? }`
- `PrefetchResponse`：`{ job_id, status }`
- `RetranslateRequest`：`{ novel_id, segment_keys, target_lang }`
- `GlossaryEntry`：`{ id?, novel_id?, source, target, direction? }`
- `JobStatusResponse`：`{ job_id, status, progress?, error?, created_at, updated_at }`

**M1 阶段 handler 策略：**
- `prefetch`：完整实现入队逻辑（任务 3.5）
- `retranslate`：返回 `501 Not Implemented`（M2 实现）
- `jobs/{id}`：查询 `translation_jobs` 表返回状态
- `glossary CRUD`：完整实现，使用已有 `translation_glossary` 表

**验收：**
- 所有路由可通过编译且鉴权生效
- `prefetch` 和 `glossary` 接口功能完整
- `retranslate` 明确返回 501

### 3.5 预翻译入队

**文件：** `server/src/modules/translation/handlers.rs`、`service.rs`

**设计：**
- `POST /translation/prefetch` 收到请求后：
  1. 基于 `(novel_id, target_lang)` 检查是否已有 `queued/running` 状态的任务
  2. 若有，直接返回已有 `job_id`
  3. 若无，在 `translation_jobs` 表插入一条 `queued` 记录，返回 `job_id`
- `chapter_range` 为可选字段，空则表示全书
- 入队即返回，不等待执行

**验收：**
- 重复请求返回同一 `job_id`（幂等）
- 入队后 `GET /translation/jobs/{id}` 可查到 `queued` 状态

## 4. 里程碑 M2：翻译引擎完善（P1 后端）

### 4.1 进程内 Worker

**新增文件：** `server/src/modules/translation/jobs.rs`

**设计：**
- 在 `AppState` 初始化时 spawn 1~2 个 tokio 任务作为 worker
- worker 循环逻辑：
  1. `SELECT ... FROM translation_jobs WHERE status = 'queued' ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED`（SQLite 无 SKIP LOCKED，改用 `UPDATE ... SET status='running' WHERE id = (SELECT id FROM ... WHERE status='queued' LIMIT 1)` 原子 claim）
  2. 查询该小说的章节列表，按 `chapter_range` 过滤
  3. 逐章逐段调用翻译服务，结果写入缓存
  4. 更新进度 `progress = done_count / total_count`
  5. 全部完成 → `status = 'done'`，出错 → `status = 'failed', error = reason`
- 并发控制：通过 `Semaphore(2)` 限制同时运行的任务数
- 重试：`failed` 任务可手动重试（重新入队），不自动重试

**Worker 启停：**
- 使用 `CancellationToken` 控制优雅关闭
- `main.rs` 中 `tokio::spawn(run_worker(state.clone(), cancel.clone()))`
- 关闭时将 `running` 任务回退为 `queued`（防止丢失）

**验收：**
- 入队任务自动被 worker 消费并完成
- 进度可查询且递增
- 出错时状态为 `failed` 并记录原因
- 进程重启后 `running` 任务被正确恢复

### 4.2 glossary_version 真值化

**文件：** `server/src/modules/translation/service.rs`

**设计：**
- 新增函数 `compute_glossary_version(pool, novel_id) -> u64`
- 计算：`hash(所有有效 glossary 条目的 (source, target, direction) 排序拼接)`
- 在构建 `CacheKey` 时调用此函数获取真实版本号
- 替换当前写死的 `glossary_version: 1`

**性能考量：**
- glossary 通常数量少（百级），哈希计算可忽略
- 可在 moka 缓存中暂存版本号，TTL 5 分钟，避免每次翻译都查

**验收：**
- 修改 glossary 后，新翻译请求的 CacheKey 中 glossary_version 发生变化
- 未修改 glossary 时，版本号稳定不变

### 4.3 术语变更局部失效

**文件：** `server/src/modules/translation/cache.rs`、`server/src/modules/translation/handlers.rs`

**设计：**
- 当 glossary CRUD 操作发生时（新增/更新/删除）：
  1. 获取受影响的 `novel_id`（全局术语则影响所有小说）
  2. 计算 `affected_novel_ids` 列表
  3. 在 L1 moka 缓存中扫描 key 前缀匹配的条目并失效
  4. 在 L2 SQLite 中 `UPDATE translation_segments SET invalidated = 1 WHERE novel_id IN (...) AND glossary_version < current_version`
- 失效范围：`(novel_id, segment, model, prompt_version, direction)` 精准匹配
- 不全量清空缓存

**验收：**
- 修改词表后，只有相关小说的翻译缓存失效
- 其他小说的缓存仍命中

### 4.4 Retranslate 执行

**文件：** `server/src/modules/translation/handlers.rs`、`service.rs`

**设计：**
- `POST /translation/retranslate` 收到请求后：
  1. 按 `segment_keys` 列表逐个失效 L1+L2 缓存
  2. 逐个重新调用翻译服务
  3. 返回翻译结果列表
- `segment_keys` 限制最多 50 个（防止滥用）

**验收：**
- retranslate 后获取的翻译结果为重新生成的内容
- 未被指定的 segment 缓存不受影响

## 5. 里程碑 M3：前端体验对齐（P1 前端）

### 5.1 注册开关联动

**后端：** 已在 M1 任务 3.3 中提供 `GET /auth/public-config`
**前端文件：** `web/src/router/index.ts`、`web/src/pages/LoginPage.vue`、`web/src/pages/RegisterPage.vue`、`web/src/stores/auth.ts`

**设计：**
- `auth.ts` store 中新增 `registrationEnabled` 状态
- `init()` 时调用 `GET /auth/public-config` 获取开关状态
- 路由守卫：`beforeEnter` 中检查 `registrationEnabled`，为 false 时重定向到 `/login`
- `LoginPage.vue`：注册链接按 `registrationEnabled` 条件渲染

**验收：**
- 注册关闭时，`/register` 路由重定向到 `/login`
- 登录页不显示注册链接
- 注册开启时恢复正常

### 5.2 断点续读偏移恢复

**文件：** `web/src/stores/reader.ts`、`web/src/pages/ReaderPage.vue`

**设计：**
- `saveProgress` 时保存 `offset_in_segment: window.scrollY`（已有）
- `resumeReading` 加载段落后：
  1. `await nextTick()`
  2. `window.scrollTo(0, offset_in_segment)`
- 后端进度接口增加 `offset_in_segment` 字段（当前仅有 `chapter_or_page_idx`）
- 保存防抖：300ms 内合并写入，避免高频更新

**验收：**
- 刷新阅读页后恢复到章节内相近滚动位置
- 不影响正常的章节切换和进度保存

### 5.3 错误对象统一

**文件：** `web/src/api/client.ts` 及各页面 catch 分支

**设计：**
- `client.ts` 响应拦截器统一输出结构化错误：
  ```typescript
  { code: number, message: string, status: number }
  ```
- 网络错误（无响应）统一为 `{ code: 0, message: "网络错误", status: 0 }`
- 各页面 catch 分支统一从 `err.message` 读取错误提示

**验收：**
- 所有错误场景（网络断开、4xx、5xx）都展示一致的错误消息格式
- 无 `e.response?.data` 等不稳定访问

### 5.4 会话探测稳定化

**文件：** `web/src/stores/auth.ts`、`web/src/router/index.ts`

**设计：**
- `init()` 使用单例 promise 模式：
  ```typescript
  private initPromise: Promise<void> | null = null
  async init() {
    if (this.initPromise) return this.initPromise
    this.initPromise = this._doInit()
    return this.initPromise
  }
  ```
- 路由守卫中 await init() 后再判断登录状态
- 401 响应时清除用户状态但不触发循环跳转（通过标志位防止重复）

**验收：**
- 不出现 401 循环跳转
- 页面刷新后会话状态正确恢复

## 6. 依赖关系图

```
M1 (P0):
  3.1 CORS ──┐
  3.2 限流 ──┼──→ 3.4 翻译路由骨架 ──→ 3.5 预翻译入队
  3.3 注册 ──┘

M2 (P1 后端):
  3.5 预翻译入队 ──→ 4.1 Worker
  4.2 版本化 ──→ 4.3 局部失效 ──→ 4.4 Retranslate
  4.1 Worker ──→ 4.4 Retranslate (共享翻译服务)

M3 (P1 前端):
  3.3 注册增强 ──→ 5.1 注册联动
  5.2 续读偏移 ── (独立)
  5.3 错误统一 ── (独立)
  5.4 会话探测 ── (独立)
```

## 7. 不在范围内

以下内容留给 P2 阶段：
- 测试补齐（单元/集成/E2E）
- 审计日志补齐
- E2E 验收场景自动化
- 性能优化与缓存命中率监控

## 8. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 限流误伤正常请求 | 初始阈值宽松，通过日志观察后再收紧 |
| Worker 与 API 争抢 CPU | Semaphore 限制并发为 2，翻译主要是网络 I/O |
| glossary 哈希碰撞 | 使用 64 位哈希，实际碰撞概率可忽略 |
| 前端路由守卫循环跳转 | init 单例 promise + 401 标志位双重防护 |
| SQLite 写竞争 | Worker 状态更新用短事务，翻译结果批量写入 |
