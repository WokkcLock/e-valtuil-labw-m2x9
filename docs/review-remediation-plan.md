# 在线小说阅读网站审查后的修正与改进方案（v1）

## 1. 文档目的与适用范围

本文档用于承接 `docs/design.md` 的设计目标，对当前代码实现进行差距审查，并给出可直接执行的修正与改进计划。  
目标读者是“执行型 AI/工程同学”，强调任务可落地、验收可量化、风险可控。

适用范围：
- 后端：`server/`（Rust + Axum + SQLx + SQLite）
- 前端：`web/`（Vue3 + Vite + Router + Pinia）
- 部署：`Dockerfile` + `docker-compose.yml` 单服务容器部署

---

## 2. 原始设计基线（来自 `docs/design.md`）

以下是本次审查采用的“应实现状态”（Target State）：

1. 技术架构
- 单进程 Rust 同时提供 API 与静态资源，支持 SPA fallback。
- SQLite 作为业务库与 L2 缓存，进程内 L1 缓存（LRU + TTL）。

2. 领域与模块
- 模块应覆盖：`auth`、`novel`、`reader`、`translation`、`cache`、`jobs`、`audit`。
- 翻译能力应包括：即时翻译、预翻译、重翻译、术语管理、任务状态查询。

3. API（关键）
- 鉴权：注册/登录/登出/会话查询。
- 阅读：目录、分段、进度读写。
- 翻译：`instant/prefetch/retranslate/jobs/glossary CRUD`。

4. 安全
- Argon2 密码哈希 + HttpOnly Session Cookie。
- 基础限流（登录/上传/翻译）。
- CORS 限制为站点自身域名；必要时 CSRF 防护。

5. 阅读体验
- 断点续读应保证“章节 + 段内偏移”一致恢复。

6. 测试验收
- 单元/集成/E2E 应覆盖缓存复用、局部失效、预翻译命中率、注册开关行为等。

---

## 3. 当前实现现状（As-Is）

## 3.1 已完成且方向正确

1. 单服务架构已成立
- API + 静态资源 + SPA fallback 已实现：`server/src/app.rs`。

2. 基础鉴权流程已可用
- 登录/登出/会话接口存在：`server/src/modules/auth/routes.rs`。
- 会话 Cookie（HttpOnly + SameSite）已设置：`server/src/modules/auth/session.rs`。

3. 注册开关与邮箱验证码后端已接入
- `AUTH_REGISTRATION_ENABLED` 生效：`server/src/modules/auth/handlers.rs`。
- 验证码表/逻辑存在：`email_verification_codes` + handler 流程。

4. 管理员直建用户能力已存在
- `elab-server admin user create --email --password`：`server/src/main.rs` + `server/src/admin.rs`。

5. 上传与阅读主链路可跑通
- 上传、目录、分段、进度读写接口存在：`server/src/modules/novel/*`、`server/src/modules/reader/*`。

6. 翻译基础链路可跑通
- `POST /translation/instant` 存在，L1+L2 缓存读写已落地：`server/src/modules/translation/*`。

## 3.2 与设计不一致或风险较高的问题

### P0（必须优先修复）

1. 翻译 API 闭环缺失
- 当前仅 `POST /translation/instant`，缺失 `prefetch/retranslate/jobs/glossary` 路由。
- 影响：设计核心能力未完成，无法进入“稳定可用”阶段。
- 证据：`server/src/modules/translation/routes.rs`。

2. 安全基线不达标
- CORS 仍为 `allow_origin(Any)`。
- 限流仅有配置项，未见中间件实际生效。
- 影响：跨域攻击面扩大，接口可被高频打爆。
- 证据：`server/src/app.rs`、`server/src/config.rs`。

### P1（应在 P0 后尽快完成）

3. 翻译版本化策略未完整实现
- `glossary_version` 在服务中写死为 `1`，无法反映词表真实版本变化。
- `translation_jobs` 已建表但没有任务执行链路。
- 影响：术语更新后无法精准局部失效；预翻译不可用。
- 证据：`server/src/modules/translation/service.rs`、`server/migrations/20260521000009_translation_jobs.sql`。

4. 注册开关前后端不一致
- 前端总是暴露 `/register` 路由和登录页注册链接。
- 影响：当后端关闭注册时，用户仍能进入注册流程并遇到 403，体验与设计不一致。
- 证据：`web/src/router/index.ts`、`web/src/pages/LoginPage.vue`。

5. 断点续读仅恢复章节，不恢复段内偏移
- 保存了 `window.scrollY`，但恢复时只按 `chapter_or_page_idx` 加载。
- 影响：刷新/重进后阅读位置跳动，无法满足一致性策略。
- 证据：`web/src/stores/reader.ts`、`web/src/pages/ReaderPage.vue`。

6. SMTP 缺失时验证码逻辑“软降级”风险
- 未配置 SMTP 时只打印验证码日志并返回成功。
- 影响：生产环境可能出现“看似发送成功，实际用户收不到码”；同时存在泄漏风险。
- 证据：`server/src/modules/auth/handlers.rs`。

### P2（稳定性/可维护性改进）

7. 前端错误处理模型不统一
- axios 拦截器可能抛 `Error`，页面仍按 `e.response` 读取，提示不稳定。
- 证据：`web/src/api/client.ts`、`web/src/pages/LoginPage.vue`、`web/src/pages/RegisterPage.vue`。

8. 测试覆盖不足
- 当前测试偏基础健康与鉴权，缺失翻译缓存复用、局部失效、预翻译任务等关键场景。
- 证据：`server/tests/*`。

---

## 4. 差距矩阵（Design vs Current）

| 主题 | 设计目标 | 当前状态 | 风险 | 优先级 |
|---|---|---|---|---|
| 翻译 API 完整性 | instant/prefetch/retranslate/jobs/glossary 全量 | 仅 instant | 功能闭环缺失 | P0 |
| CORS 与限流 | 自域名 CORS + 关键接口限流 | Any + 未实装限流 | 安全与可用性风险 | P0 |
| 翻译版本化 | glossary_version 可追踪、局部失效 | version 固定值 | 缓存错误失效范围 | P1 |
| 预翻译任务 | translation_jobs 可执行可查询 | 仅建表 | 性能优化目标落空 | P1 |
| 注册开关 UI | 前端按开关展示注册入口 | 总是展示 | 用户误导与闪屏风险 | P1 |
| 断点续读一致性 | 章节 + 段内偏移恢复 | 只恢复章节 | 阅读体验退化 | P1 |
| 错误处理一致性 | 前端错误对象统一 | 多种错误模型混用 | 提示不稳定、定位困难 | P2 |
| 测试验收 | 覆盖核心验收场景 | 覆盖不足 | 回归风险高 | P2 |

---

## 5. 修正与改进总体策略

策略原则：
1. 先补安全与主链路闭环（P0），再补体验与一致性（P1），最后补可维护性（P2）。
2. 每个阶段都要求“代码 + 测试 + 文档”同时提交。
3. 不做大拆分，继续保持单体单服务部署形态。

建议执行阶段：
- 阶段 A：安全与翻译接口闭环（P0）
- 阶段 B：翻译版本化与预翻译任务（P1）
- 阶段 C：前端一致性与阅读体验（P1）
- 阶段 D：测试补齐与验收（P2）

---

## 6. 分阶段详细改进计划（可直接执行）

## 6.1 阶段 A（P0）：安全与翻译接口闭环

### A.1 目标
- 让系统达到“可上线的最小安全基线 + 翻译能力完整入口”。

### A.2 后端任务

1. 完成翻译路由扩展
- 文件：`server/src/modules/translation/routes.rs`
- 新增路由：
  - `POST /translation/prefetch`
  - `POST /translation/retranslate`
  - `GET /translation/jobs/{job_id}`
  - `GET /translation/glossary`
  - `POST /translation/glossary`
  - `PUT /translation/glossary/{id}`
  - `DELETE /translation/glossary/{id}`

2. 增加对应 handler/model/service
- 文件：`server/src/modules/translation/handlers.rs`、`models.rs`、`service.rs`
- 要求：
  - 请求与响应字段命名与 `docs/design.md` 一致。
  - `retranslate` 仅针对目标分段 key 执行失效 + 重译。

3. 收紧 CORS 策略
- 文件：`server/src/app.rs`
- 动作：
  - 从 `APP_BASE_URL` 解析允许源；
  - 移除 `allow_origin(Any)`。

4. 实装限流
- 文件建议：
  - `server/src/app.rs`（全局层）
  - 或新增 `server/src/modules/auth/rate_limit.rs` / `server/src/middleware/`
- 接口范围：
  - 登录、验证码发送、上传、翻译 instant/prefetch/retranslate。
- 限流配置使用已有 env 字段：`RATE_LIMIT_*`。

5. 注册安全开关增强
- 文件：`server/src/modules/auth/handlers.rs` / `server/src/config.rs`
- 要求：
  - 当 `AUTH_REGISTRATION_ENABLED=true` 且 SMTP 关键配置缺失时，注册相关接口直接返回配置错误；
  - 不再以日志明文输出验证码作为默认生产行为。

### A.3 验收标准
- `/translation/*` 接口组完整可访问（含鉴权与参数校验）。
- CORS 仅允许配置域名，跨域非法来源被拒绝。
- 限流在压力下返回明确错误码，不影响健康请求。
- 注册开启但 SMTP 缺失时，接口返回可解释错误，不“假成功”。

---

## 6.2 阶段 B（P1）：翻译版本化与预翻译任务

### B.1 目标
- 实现翻译缓存“可控失效”，并提供预翻译可观测任务链路。

### B.2 后端任务

1. glossary_version 真值化
- 文件：`server/src/modules/translation/service.rs`
- 动作：
  - 根据 `translation_glossary` 统计当前有效版本（全局词表 + 书籍词表）；
  - 将真实版本写入 `CacheKey.glossary_version`。

2. 术语变更触发局部失效
- 文件：`translation/cache.rs` + glossary handlers
- 规则：
  - 仅失效“受影响 novel + segment + model + prompt_version + direction”的 key。
  - 不能全量清空。

3. 预翻译任务执行器
- 新增模块建议：`server/src/modules/translation/jobs.rs`
- 能力：
  - 创建任务（queued）
  - 后台 worker 消费（running）
  - 更新进度、失败原因（done/failed）
  - `GET /translation/jobs/{id}` 查询状态

4. 审计补齐
- 在翻译关键动作写入审计：`translate`、`retranslate`、`prefetch`。

### B.3 验收标准
- 修改词表后，只有相关片段重译，非相关缓存仍命中。
- 预翻译任务可观察完整状态流转（queued->running->done/failed）。
- 第二次阅读同段落时命中率明显提升（可在日志或测试中体现）。

---

## 6.3 阶段 C（P1）：前端一致性与阅读体验修复

### C.1 目标
- 消除“注册/登录闪屏与错误提示不一致”，提升续读一致性。

### C.2 前端任务

1. 注册开关前后端联动
- 后端新增公开配置接口（建议）：
  - `GET /auth/public-config` 返回 `{ registration_enabled: boolean }`
- 前端改动：
  - 路由守卫根据该开关决定是否注册页可达；
  - 登录页注册链接按开关显示/隐藏。
- 涉及文件：`web/src/router/index.ts`、`web/src/pages/LoginPage.vue`、`web/src/pages/RegisterPage.vue`。

2. 修复断点续读偏移恢复
- 文件：`web/src/stores/reader.ts`、`web/src/pages/ReaderPage.vue`
- 动作：
  - `resumeReading` 加载段落后，在 `nextTick/requestAnimationFrame` 恢复 `offset_in_segment`；
  - 路由切换与定时保存保持防抖，避免频繁写库。

3. 错误对象统一
- 文件：`web/src/api/client.ts` 与各页面 catch 分支
- 动作：
  - 统一抛出结构化错误（如 `{code, message, status}`）；
  - 页面统一从同一字段读取错误消息。

4. 会话探测与跳转逻辑稳定化
- 文件：`web/src/stores/auth.ts`、`web/src/router/index.ts`
- 要求：
  - `init()` 只执行一次并可复用 promise；
  - 避免重复 401 导致的循环跳转。

### C.3 验收标准
- 注册关闭时前端不再暴露注册入口，直接访问 `/register` 也会重定向。
- 登录成功后不再回跳登录页。
- 刷新阅读页后能恢复到章节内相近滚动位置。
- 用户看到的错误提示稳定且可读。

---

## 6.4 阶段 D（P2）：测试补齐与验收基线固化

### D.1 目标
- 把设计文档中的验收条目转成自动化测试，降低回归风险。

### D.2 测试任务

1. 单元测试
- 缓存键稳定性（相同输入同 key，版本变化 key 变化）。
- L1/L2 命中与局部失效。
- 术语注入顺序与覆盖。
- 鉴权边界（未登录、跨用户访问）。

2. 集成测试
- 注册开关分支：
  - 关闭注册 -> `/auth/register*` 返回 403；
  - 开启注册 -> 发送码/注册/登录链路。
- 上传 epub/pdf -> 目录读取 -> 进度保存/恢复。
- 翻译二次命中缓存。
- `retranslate` 仅影响目标 key。

3. E2E 场景
- 新用户上传 epub 后阅读，验证封面、目录、夜间模式、续读。
- 连续翻页触发 prefetch，验证后续响应时延下降。
- 修改术语并重译，验证仅局部更新。

### D.3 验收标准
- 新增测试稳定通过。
- 覆盖核心设计条目（至少对应 `docs/design.md` 第 11 节全部清单）。

---

## 7. 交付清单（每阶段必须产出）

每个阶段必须同时交付：
1. 代码变更（后端/前端）。
2. 对应测试用例。
3. 文档更新（API 说明、配置项、已知限制）。
4. 变更说明（影响范围、回滚方式、兼容性）。

---

## 8. 建议里程碑与顺序

1. 里程碑 M1（A 阶段完成）
- 标志：翻译 API 完整、CORS 收紧、限流生效。

2. 里程碑 M2（B+C 阶段完成）
- 标志：预翻译任务可用、术语版本化可控、前端注册与续读一致。

3. 里程碑 M3（D 阶段完成）
- 标志：测试覆盖达到设计验收线，可进入持续迭代。

---

## 9. 风险与回滚策略

1. 风险：新增限流误伤正常请求  
缓解：先宽后严，增加日志与指标观测，再逐步收紧阈值。

2. 风险：词表版本化导致缓存命中骤降  
缓解：仅局部失效；保留旧记录 `invalidated` 以便回溯。

3. 风险：前端路由守卫改动引入跳转循环  
缓解：统一初始化 promise；session 探测失败与跳转条件解耦。

4. 回滚策略
- 接口新增优先保持向后兼容；
- 高风险改动可由特性开关控制（如 prefetch worker 开关）。

---

## 10. 执行建议（给其他 AI 的工作方式）

1. 先做阶段 A，再按 B->C->D 顺序推进，不建议并行推进同一模块写路径。  
2. 每个阶段先补测试骨架，再实现功能，最后补边界处理。  
3. 每次提交都附“本次满足的设计条目”和“剩余差距”。

---

## 11. 快速结论

当前项目已经完成“可运行雏形”，但距离 `docs/design.md` 目标仍有关键差距，主要集中在：
- 翻译系统闭环能力
- 安全基线（CORS/限流）
- 前后端开关一致性
- 测试验收覆盖

按本文档的 A->B->C->D 计划执行后，可达到“设计一致、可稳定上线、可持续迭代”的 v1 状态。

