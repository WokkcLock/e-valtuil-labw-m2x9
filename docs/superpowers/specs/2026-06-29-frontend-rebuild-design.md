# elab-rs 前端整站重构设计

> 日期：2026-06-29
> 状态：已与用户确认设计骨架，待转写实施计划
> 范围：`web/` 全量重写，旧前端代码废弃；后端契约以 `http://localhost:8080/api-docs/openapi.json`（v2）为准

## 1. 背景与动机

后端架构经历了大幅重构（premium 精翻改造 + 服务化拆分），前端原有 API 层几乎全部失效：

- 旧 `api/translation.ts` 调用的 9 个接口（sections/status、chapter/:cid、stale-sections、retranslate、language、detect-language、SSE events 等）**全部不存在**。
- 旧 `ChapterResponse` / `TocItem` 携带的 `translated_title`、`source_text` 等字段已删除。
- 阅读模型整体反转：从「原文为主 + 可选翻译」变为「**精翻驱动的纯译文阅读**」。

同时用户对现有暗色视觉不满意，希望阅读时「真的有在看一本书」的感觉。

结论：**前端整站重做**，从新契约出发全新设计，不背负旧代码包袱。

## 2. 后端契约（v2 · 2026-06-29）

来源：`GET /api-docs/openapi.json` + 后端源码（部分接口响应体为 `serde_json::Value`，结构以源码为准）。

### 2.1 接口清单（20 个）

| 模块 | 方法 | 路径 | 说明 |
|------|------|------|------|
| auth | POST | `/api/v1/auth/register/send-code` | 发送注册验证码 |
| auth | POST | `/api/v1/auth/register` | 注册 |
| auth | POST | `/api/v1/auth/login` | 登录 |
| auth | POST | `/api/v1/auth/logout` | 登出 |
| auth | GET | `/api/v1/auth/session` | 当前会话信息 |
| auth | GET | `/api/v1/auth/public-config` | 公开配置（是否开放注册） |
| novel | GET | `/api/v1/novels` | 小说列表（分页，folder_id 过滤） |
| novel | POST | `/api/v1/novels/upload` | 上传 EPUB（multipart `file`） |
| novel | GET | `/api/v1/novels/{novel_id}` | 小说详情 |
| novel | DELETE | `/api/v1/novels/{novel_id}` | 删除小说（级联） |
| novel | GET | `/api/v1/novels/{novel_id}/cover` | 封面图 |
| novel | GET | `/api/v1/novels/{novel_id}/download` | 下载原文件 |
| novel | PATCH | `/api/v1/novels/{novel_id}/folder` | 移动到文件夹 |
| folder | GET | `/api/v1/folders` | 文件夹列表 |
| folder | POST | `/api/v1/folders` | 创建文件夹 |
| folder | DELETE | `/api/v1/folders/{folder_id}` | 删除文件夹 |
| reader | GET | `/api/v1/novels/{novel_id}/toc` | 章节目录 |
| reader | GET | `/api/v1/translation/chapter/{chapter_id}` | **章节译文（唯一章节内容接口）** |
| reader | GET | `/api/v1/novels/{novel_id}/progress` | 获取阅读进度 |
| reader | PUT | `/api/v1/novels/{novel_id}/progress` | 上报阅读进度 |
| task | POST | `/api/v1/tasks` | 触发精翻任务 |
| task | GET | `/api/v1/tasks` | 任务列表（分页） |
| task | GET | `/api/v1/tasks/{id}` | 任务详情 + 进度 |
| task | DELETE | `/api/v1/tasks/{id}` | 删除任务记录（仅终态，译文保留） |
| task | POST | `/api/v1/tasks/{id}/cancel` | 取消任务 |

### 2.2 关键响应结构

**ChapterResponse**（`GET /translation/chapter/{chapter_id}`）
```jsonc
{ "id": "...", "chapter_idx": 0, "title": "...|null",
  "translation_text": "...",   // 整章译文；未翻译则为空字符串
  "total_chapters": 12 }
```
> ⚠️ 无 `source_text`、无 `translated_title`。前端阅读器只读译文。

**TocItem**（`GET /novels/{id}/toc`）
```jsonc
{ "id": "chapter_id",          // 用于调章节译文接口
  "chapter_idx": 0, "title": "...|null",
  "source_text_scalar_count": 1234,
  "translation_status": "..." } // 用于目录状态标记
```

**Progress**（`GET/PUT /novels/{id}/progress`）
```jsonc
{ "novel_id": "...", "section_idx": 0,   // 命名遗留，语义=chapter_idx
  "scroll_y": 0, "updated_at": 123|null }
```

**任务详情**（`GET /tasks/{id}`，源码取值）
```jsonc
{ "job_id": "...", "status": "queued|running|bootstrap|translating|done|failed|cancelled",
  "novel_id": "...",
  "progress": { "sections": { "total": N, "translated": M } } }
```

**任务列表**（`GET /tasks?page&per_page`）
```jsonc
{ "page": 1, "per_page": 20, "total": N,
  "items": [{ "job_id", "novel_id", "status", "created_at" }] }
```

**触发任务**（`POST /tasks`，body `{ novel_id }`）
```jsonc
{ "job_id": "...", "status": "queued" }   // 同 novel 有进行中 job 则复用
```

## 3. 功能范围

**保留：**
1. 📚 书架 + 文件夹分类（列表/上传/删除/移动/下载/封面）
2. 📖 阅读器（目录、上下章、进度同步、滚动位置恢复）
3. ⬆️ EPUB 上传 + 封面展示 + 下载原文件

**砍掉（YAGNI）：**
- 划词翻译（SelectionTooltip）
- 独立翻译任务管理面板
- 主题切换（亮/暗）
- 字体/字号/行距等阅读偏好设置
- 双语对照 / 原文阅读（后端已无原文接口）
- 语言检测 / 手动重译 / glossary / SSE 实时推送

## 4. 技术栈

沿用现有依赖（均已安装），不引入新框架：
- Vue 3.5 + TypeScript + Vite 8
- Pinia（状态管理）
- Vue Router 4（history mode）
- Tailwind CSS 4（样式）
- axios（HTTP）
- vitest（**新增**，仅核心逻辑单测）

## 5. 阅读模型与产品决策

| 决策 | 选择 | 说明 |
|------|------|------|
| 阅读内容 | 纯译文（A） | 章节接口只返回 `translation_text`；未翻译章节优雅占位 |
| 触发精翻 | 手动触发（决策 1） | 上传后不自动跑；书卡「开始翻译」按钮才入队（省 LLM 成本） |
| 翻译交互位置 | 融进书架（A） | 状态徽章 + 触发 + 进度都在书架；阅读器只管读 |
| 未翻译章节 | 优雅占位 + 引导（决策 2） | 阅读器正文区显示「本章尚未翻译」+「返回书架翻译」，不在阅读器内触发翻译 |

**核心阅读流程：**
```
上传 EPUB → 书卡(未翻译) → 点「开始翻译」→ POST /tasks → 轮询 GET /tasks/:id
→ status=done → 书卡(已译完) → 点「打开阅读」→ getToc → 选章
→ getChapterTranslation(chapter_id) → 渲染 translation_text
```

## 6. 目录结构（全新）

```
web/src/
├── main.ts / App.vue
├── router/index.ts              路由守卫：未登录 → /login
├── api/
│   ├── client.ts                axios 实例 + 拦截器（401→登录、code≠0→toast）
│   ├── auth.ts                  register/send-code, register, login, logout, session, public-config
│   ├── novels.ts                list, get, upload, delete, download, coverUrl, move-to-folder
│   │                            + folders: list, create, delete
│   ├── reader.ts                getToc, getChapterTranslation(chapter_id),
│   │                            getProgress, updateProgress(chapter_idx, scroll_y)
│   └── tasks.ts                 create(novel_id), detail(id), list(page,per_page),
│                                cancel(id), delete(id)
├── stores/
│   ├── auth.ts                  会话 + 当前用户 + public-config
│   ├── library.ts               书架列表 + 文件夹 + 上传/删除/移动
│   ├── tasks.ts                 精翻任务 + 进度轮询（书架徽章数据源）
│   └── reader.ts                目录 + 当前章节译文 + 进度同步
├── pages/
│   ├── LoginPage.vue
│   ├── RegisterPage.vue
│   ├── LibraryPage.vue          文件夹侧栏 + 书卡网格 + 上传 + 触发翻译
│   └── ReaderPage.vue           目录侧栏 + 译文正文 + 上下章 + 进度
├── components/
│   ├── BookCard.vue             封面 + 状态徽章 + 触发翻译/进度条/打开阅读
│   ├── FolderSidebar.vue
│   ├── FileUploader.vue
│   ├── TocSidebar.vue           每章状态圆点
│   ├── ReaderContent.vue        渲染译文，宣纸排版；空译文→占位
│   └── ChapterNav.vue           上一章/下一章 + 章节进度
└── styles/
    ├── main.css                 Tailwind 入口 + 全局重置
    └── theme.css                宣纸主题 CSS 变量 + 阅读区排版
```

## 7. 数据流

| # | 流程 | 接口 |
|---|------|------|
| ① | 上传 | `POST /novels/upload` → 刷新书架（书卡=未翻译） |
| ② | 触发翻译 | BookCard「开始翻译」→ `POST /tasks` → 拿 job_id |
| ③ | 进度轮询 | tasks store 每 3s `GET /tasks/:id` → 书卡徽章「翻译中 42%」 |
| ④ | 完成解锁 | status=done → 书卡「已译完」，可点开阅读 |
| ⑤ | 阅读 | `GET /toc` → 选章 → `GET /translation/chapter/{chapter_id}` → 渲染译文 |
| ⑥ | 进度同步 | 滚动 debounce(500ms) → `PUT /progress`；进书 → `GET /progress` 恢复 |

**轮询边界：** 进入书架页启动轮询，离开书架页（路由切换 / unmount）停止轮询，避免空转。任务到终态（done/failed/cancelled）立即停止该 job 的轮询。

## 8. 视觉设计系统（宣纸书卷）

```css
/* theme.css */
--paper:        #f4ecd8;   /* 宣纸主背景 */
--paper-deep:   #ebe0c4;   /* 侧栏/次级面板 */
--paper-card:   #faf3e0;   /* 书卡底色 */
--ink:          #3a2e1f;   /* 正文墨色 */
--ink-soft:     #6b5436;   /* 次级文字 */
--accent:       #8b6f47;   /* 赭石：按钮/链接/选中 */
--accent-hover: #6f5733;
--border:       #d9c9a3;
--ok:           #4a6b3a;   /* 已译完（绿） */
--warn:         #8a6d3b;   /* 翻译中（黄） */
--muted:        #9a8560;   /* 未翻译（灰） */
```

- **字体**：全站 `Noto Serif SC`（思源宋体），fallback 衬线
- **阅读区排版**：`max-width: 720px` 居中、`line-height: 2.0`、`text-indent: 2em`、正文 `17px`、段落间距 `1em`
- **书架**：宣纸底，书卡为 `--paper-card` 柔阴影卡片；徽章三态（绿/黄/灰）
- **默认主题**：宣纸暖色，无暗色模式（主题切换已砍）

## 9. 关键组件行为

| 组件 | 行为 |
|------|------|
| `BookCard` | 封面+标题+状态徽章；未翻译→「开始翻译」；翻译中→进度条；已译完→「打开阅读」 |
| `tasks` store | 触发后存 job_id，每 3s 轮询 `GET /tasks/:id`，终态停止；离开书架页停止 |
| `ReaderContent` | 渲染 `translation_text`；空字符串→未翻译占位「本章尚未翻译 · 返回书架翻译」 |
| `TocSidebar` | 每章状态圆点（绿=已译/灰=未译）；未译章节可点，正文显示占位 |
| `reader` store | 进书按 `progress.scroll_y` 恢复；滚动 `debounce(500ms)` → `PUT progress`；与上次相同 chapter_idx+scroll_y 时跳过上报 |

## 10. 错误处理

- **`client.ts` 拦截器**：HTTP 401 → 清 auth、跳 `/login`；响应 `code !== 0` → reject 并触发全局 toast；网络错 → toast「网络异常」
- **未翻译章节**：`translation_text` 为空 → `ReaderContent` 占位组件，不报错
- **翻译失败**：job `status=failed` → 书卡徽章「翻译失败」+ 可重新触发
- **加载态**：书架/目录/章节均有 loading 占位，避免闪屏

## 11. 测试策略

项目现状无前端测试基建。推荐：
- **新增 vitest**，覆盖核心逻辑：
  - `reader` store：进度同步去重逻辑（同 chapter+scroll 跳过）
  - `tasks` store：轮询状态机（终态停止、离开页停止）
  - `api/client.ts`：拦截器（401、code≠0）
- **UI 组件**：手动验证 + `vue-tsc` 类型检查把关
- 不做 E2E 全覆盖（YAGNI）

## 12. 不在本次范围

- 阅读偏好设置（字体/字号/行距/主题）—— 砍掉，未来如需可加
- 划词、笔记、书签
- 原文/双语对照 —— 后端契约已不支持，如需要先改后端
- 任务管理独立页面 —— 融进书架，不单列

## 13. 验收标准

1. 旧前端代码完全替换，无残留失效调用
2. 全部 20 个后端接口按 §2 契约对接，类型严格（vue-tsc 通过）
3. 上传 → 手动触发精翻 → 进度轮询 → 译完阅读 全链路跑通
4. 阅读进度跨章节、跨刷新可恢复
5. 视觉为宣纸书卷风，默认暖色，无暗色残留
6. 核心逻辑 vitest 单测通过
