# Translation Section Frontend Adaptation

日期: 2026-05-26

## 目标

适配后端 section-based 翻译重构，更新前端 Vue 3 + TypeScript 代码对接新 API，实现渐进式翻译渲染、选区重翻译浮动按钮、glossary 过时提示条。

## 前置条件

后端 Translation Section Redesign 已完成（见 `2026-05-25-translation-section-redesign.md`），以下 API 已可用：

- `GET /novels/{novelId}/chapters/{chapterId}/sections`
- `POST /translation/sections/status`
- `GET /translation/chapter/{chapterId}`
- `GET /translation/stale-sections?novel_id=xxx`
- `POST /translation/retranslate`
- `GET /translation/jobs/{id}`

旧接口 `POST /translation/instant` 已删除。

## 1. API 层重写

### 1.1 `api/translation.ts` 完全重写

删除 `instantTranslate()` 及相关类型，新增：

```typescript
// --- Types ---

interface SectionInfo {
  id: string
  idx: number
  char_count: number
  translation_status: 'ready' | 'translating' | 'none'
}

interface SectionsResponse {
  chapter_id: string
  sections: SectionInfo[]
}

interface SectionStatusItem {
  id: string
  status: 'ready' | 'translating' | 'none'
  translated_text?: string
}

interface SectionsStatusResponse {
  sections: SectionStatusItem[]
}

interface ChapterTranslationResponse {
  translated_text: string
  sections: { id: string; translated_text: string }[]
}

interface StaleSectionItem {
  section_id: string
  chapter_id: string
  chapter_idx: number
  glossary_version: number
}

interface StaleSectionsResponse {
  current_glossary_version: number
  stale_sections: StaleSectionItem[]
}

interface RetranslateResponse {
  affected_section_ids: string[]
  job_id: string
}

interface JobStatusResponse {
  job_id: string
  status: string
  progress: number
  error: string | null
}

// --- API Methods ---

getSections(novelId: string, chapterId: string): SectionsResponse
batchSectionsStatus(sectionIds: string[]): SectionsStatusResponse
getChapterTranslation(chapterId: string): ChapterTranslationResponse
getStaleSections(novelId: string): StaleSectionsResponse
retranslate(params): RetranslateResponse
getJobStatus(jobId: string): JobStatusResponse
```

## 2. Store 层重写

### 2.1 `stores/translation.ts` 完全重写

```typescript
State:
  enabled: boolean
  sections: Map<string, SectionData>
    // SectionData = { id, idx, status, translatedText, sourceText, charCount }
  staleCount: number
  _pollingTimer: ReturnType<typeof setInterval> | null

Methods:
  loadChapterSections(novelId, chapterId)
    → getSections() 获取 section 列表
    → batchSectionsStatus() 获取翻译状态和译文
    → 填充 sections Map

  startPolling(novelId, chapterId)
    → 每 3 秒 batchSectionsStatus()
    → 更新 sections Map 中每个 section 的 status 和 translatedText
    → 全部 ready 时停止轮询

  stopPolling()
    → 清除定时器

  toggle()
    → 切换 enabled
    → 关闭时清空 sections、stopPolling

  retranslateSection(novelId, sectionId)
    → retranslate({ novel_id, section_id })
    → affected sections 标记为 translating
    → 重启轮询

  retranslateSelection(novelId, chapterId, start, end)
    → retranslate({ novel_id, chapter_id, selection_start, selection_end })
    → 同上

  loadStaleCount(novelId)
    → getStaleSections()
    → 更新 staleCount
```

### 2.2 `stores/reader.ts` 微调

无需大改。`loadSegment()` 返回的 `currentSegment` 已包含 `id` 字段（即 chapter_id），供 translation store 加载 sections。

### 2.3 `stores/settings.ts` 微调

删除 `translationApiMode` 和 `translationModel` 相关字段和方法（后端已固定 model）。

## 3. 组件变更

### 3.1 新增组件

**`SectionRenderer.vue`** — 单个 section 渲染器

Props: `{ section: SectionData, enabled: boolean }`

渲染逻辑：
- `enabled=false` → 显示 `sourceText`（原文）
- `enabled=true && status=ready` → 显示 `translatedText`（带淡入动画）
- `enabled=true && status=translating` → 显示半透明原文 + 底部加载指示器
- `enabled=true && status=none` → 显示原文

每个 section 右上角显示小 `⟳` 按钮（hover 时出现），点击触发 `retranslateSection()`。

**`SelectionTooltip.vue`** — 选区浮动按钮

功能：
- 监听 `mouseup` 事件，检测 `window.getSelection()`
- 有非空选区时，计算选区位置（`getBoundingClientRect`）
- 在选区上方/下方显示 "⟳ 重新翻译" 浮动胶囊按钮
- 点击按钮：
  1. 计算选区在章节 source_text 中的 UTF-8 字节偏移
  2. 调用 `retranslateSelection(novelId, chapterId, start, end)`
  3. 显示 toast "已提交重翻译请求"
  4. 清除选区，隐藏浮动按钮
- 选区消失时自动隐藏

位置计算：
- 使用 `Selection.anchorNode` 和 `Selection.focusNode` 找到所属 section DOM 元素
- 通过 `data-section-idx` 属性定位 section
- 偏移量需要从 DOM 字符偏移转换为章节 source_text 的 UTF-8 字节偏移

**`StaleBanner.vue`** — Glossary 过时提示条

显示条件：`translationStore.staleCount > 0 && translationStore.enabled`

内容：`"术语表已更新，N 个小节的翻译可能过时"`

操作：
- [查看详情] → 展开显示过时 section 列表（章节号 + section idx）
- [全部重翻译] → 逐个触发 retranslateSection()
- [✕ 关闭] → 本次阅读会话内隐藏（session storage 标记）

### 3.2 改造组件

**`ReaderPage.vue`**

变更：
- 删除 `<TranslationPanel />`
- 新增 `<StaleBanner />`
- 文章体从单一 `{{ source_text }}` 改为 `<SectionRenderer>` 循环
- 新增 `<SelectionTooltip />`
- `onMounted` 中：加载章节后，若翻译开启，调用 `loadChapterSections()` + `startPolling()`
- `navigate()` 中：切换章节时重新加载 sections

**`SettingsPage.vue`**

删除整个 Translation section（apiMode + model 设置）。

### 3.3 删除组件

**`TranslationPanel.vue`** — 被 SectionRenderer + SelectionTooltip 替代，删除。

## 4. 交互流程

### 4.1 打开章节

```
用户打开第 K 章
  → reader.loadSegment(K) → 获取章节 source_text、id
  → translationStore.enabled?
    → 是: loadChapterSections(novelId, chapterId)
           → 获取 section 列表和翻译状态
           → startPolling()
    → 否: 不加载翻译数据，只显示原文
  → 渲染 SectionRenderer × N
```

### 4.2 切换章节

```
用户点击 Next/Previous 或 TOC
  → reader.loadSegment(newIdx)
  → translationStore.stopPolling()
  → 若 enabled: loadChapterSections + startPolling
```

### 4.3 翻译开关

```
用户点击「译」按钮
  → toggle()
  → 开启: loadChapterSections + startPolling + loadStaleCount
  → 关闭: 清空 sections + stopPolling
```

### 4.4 选区重翻译

```
用户选中文字
  → SelectionTooltip 显示浮动按钮
  → 用户点击 "⟳ 重新翻译"
  → 计算 UTF-8 偏移
  → retranslateSelection(novelId, chapterId, start, end)
  → affected sections 标记为 translating
  → 重启轮询
```

### 4.5 Section 快捷重翻译

```
用户 hover 某 section → 右上角出现 ⟳ 按钮
  → 点击 → retranslateSection(novelId, sectionId)
  → 该 section 标记为 translating
  → 重启轮询
```

## 5. 文件变更清单

| 文件 | 操作 | 说明 |
|------|------|------|
| `api/translation.ts` | 重写 | 新 section-based API |
| `stores/translation.ts` | 重写 | section-aware 状态管理 |
| `stores/settings.ts` | 修改 | 删除翻译设置字段 |
| `components/SectionRenderer.vue` | 新增 | Section 渲染组件 |
| `components/SelectionTooltip.vue` | 新增 | 选区浮动按钮 |
| `components/StaleBanner.vue` | 新增 | Glossary 过时提示 |
| `components/TranslationPanel.vue` | 删除 | 被新组件替代 |
| `pages/ReaderPage.vue` | 修改 | 集成新组件和数据流 |
| `pages/SettingsPage.vue` | 修改 | 删除翻译设置 section |

## 6. 不涉及的部分

- `api/reader.ts` — 无需改动，getSegment/getProgress 接口不变
- `stores/reader.ts` — 仅微调（如果需要）
- Auth / Library / Novel 上传 — 完全无关
- 后端代码 — 已完成，不涉及
