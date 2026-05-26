# Translation Section Frontend Adaptation — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rewrite frontend translation layer to use section-based backend APIs, replacing broken `/translation/instant` calls with progressive section rendering, selection retranslate tooltip, and glossary stale banner.

**Architecture:** Replace the old TranslationPanel (single chapter-level translation) with section-aware components: SectionRenderer displays per-section translations progressively, SelectionTooltip provides floating retranslate button on text selection, StaleBanner warns about outdated glossary translations. The translation store manages section-level state with polling.

**Tech Stack:** Vue 3, TypeScript (strict), Pinia 3, Vite, Tailwind CSS 4, Axios

**Parallel execution groups:**
- **Phase 1 (parallel):** Task 1 + Task 3
- **Phase 2:** Task 2 (depends on Task 1)
- **Phase 3 (parallel):** Task 4 + Task 5 + Task 6 (depend on Task 2)
- **Phase 4 (parallel):** Task 7 + Task 8 (depend on Phase 3)
- **Phase 5:** Task 9 (final verification)

---

### Task 1: API Layer Rewrite

**Files:**
- Rewrite: `web/src/api/translation.ts`

- [ ] **Step 1: Rewrite `api/translation.ts` with all new types and methods**

```typescript
import apiClient from './client'

// --- Types ---

export interface SectionInfo {
  id: string
  idx: number
  char_count: number
  translation_status: 'ready' | 'translating' | 'none'
}

export interface SectionsResponse {
  chapter_id: string
  sections: SectionInfo[]
}

export interface SectionStatusItem {
  id: string
  status: 'ready' | 'translating' | 'none'
  translated_text?: string
}

export interface SectionsStatusResponse {
  sections: SectionStatusItem[]
}

export interface ChapterTranslationResponse {
  translated_text: string
  sections: { id: string; translated_text: string }[]
}

export interface StaleSectionItem {
  section_id: string
  chapter_id: string
  chapter_idx: number
  glossary_version: number
}

export interface StaleSectionsResponse {
  current_glossary_version: number
  stale_sections: StaleSectionItem[]
}

export interface RetranslateResponse {
  affected_section_ids: string[]
  job_id: string
}

export interface JobStatusResponse {
  job_id: string
  status: string
  progress: number
  error: string | null
}

// --- API Methods ---

export const translationApi = {
  getSections(novelId: string, chapterId: string) {
    return apiClient.get<SectionsResponse>(
      `/novels/${novelId}/chapters/${chapterId}/sections`,
    )
  },

  batchSectionsStatus(sectionIds: string[]) {
    return apiClient.post<SectionsStatusResponse>(
      '/translation/sections/status',
      { section_ids: sectionIds },
    )
  },

  getChapterTranslation(chapterId: string) {
    return apiClient.get<ChapterTranslationResponse>(
      `/translation/chapter/${chapterId}`,
    )
  },

  getStaleSections(novelId: string) {
    return apiClient.get<StaleSectionsResponse>(
      '/translation/stale-sections',
      { params: { novel_id: novelId } },
    )
  },

  retranslate(params: {
    novel_id: string
    section_id?: string
    chapter_id?: string
    selection_start?: number
    selection_end?: number
  }) {
    return apiClient.post<RetranslateResponse>(
      '/translation/retranslate',
      params,
    )
  },

  getJobStatus(jobId: string) {
    return apiClient.get<JobStatusResponse>(
      `/translation/jobs/${jobId}`,
    )
  },
}
```

- [ ] **Step 2: Verify build**

Run: `cd web && npm run build`
Expected: PASS (no other file references `api/translation.ts` types that would break yet)

---

### Task 2: Store Layer Rewrite

**Files:**
- Rewrite: `web/src/stores/translation.ts`
- Read first: `web/src/api/translation.ts` (from Task 1)

- [ ] **Step 1: Rewrite `stores/translation.ts`**

```typescript
import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import {
  translationApi,
  type SectionInfo,
  type SectionStatusItem,
} from '../api/translation'

export interface SectionData {
  id: string
  idx: number
  charCount: number
  status: 'ready' | 'translating' | 'none'
  translatedText: string | null
  sourceText: string
}

export const useTranslationStore = defineStore('translation', () => {
  const enabled = ref(false)
  const sections = ref<Map<string, SectionData>>(new Map())
  const staleCount = ref(0)
  const _pollingTimer = ref<ReturnType<typeof setInterval> | null>(null)
  const _dismissedBanner = ref(false)

  const sortedSections = computed(() =>
    Array.from(sections.value.values()).sort((a, b) => a.idx - b.idx),
  )

  const allReady = computed(() => {
    if (sections.value.size === 0) return true
    return Array.from(sections.value.values()).every((s) => s.status === 'ready')
  })

  const showStaleBanner = computed(
    () => enabled.value && staleCount.value > 0 && !_dismissedBanner.value,
  )

  function toggle() {
    enabled.value = !enabled.value
    if (!enabled.value) {
      clearSections()
    }
  }

  function clearSections() {
    sections.value.clear()
    stopPolling()
  }

  async function loadChapterSections(
    novelId: string,
    chapterId: string,
    chapterSourceText: string,
  ) {
    sections.value.clear()
    stopPolling()

    const res = await translationApi.getSections(novelId, chapterId)
    const { sections: sectionList } = res.data

    const ids: string[] = []
    for (const s of sectionList) {
      ids.push(s.id)
      sections.value.set(s.id, {
        id: s.id,
        idx: s.idx,
        charCount: s.char_count,
        status: s.translation_status,
        translatedText: null,
        sourceText: extractSourceText(chapterSourceText, s),
      })
    }

    if (ids.length > 0) {
      await refreshStatus(ids)
    }

    if (!allReady.value) {
      startPolling(novelId, chapterId)
    }
  }

  function extractSourceText(fullText: string, section: SectionInfo): string {
    // Sections are sequential; approximate source text by char_count
    // Backend stores source_text per section, but we don't have it in SectionsResponse
    // We'll use the section's char_count to slice from the full text
    // The sections are ordered by idx, starting from offset 0
    // This is an approximation; the backend has exact source_start/source_end
    const allSorted = Array.from(
      new Map(
        [...sections.value.entries()].sort(
          ([, a], [, b]) => a.idx - b.idx,
        ),
      ).entries(),
    )

    let offset = 0
    for (const [id] of allSorted) {
      const sec = sections.value.get(id)!
      if (sec.id === section.id) {
        return fullText.slice(offset, offset + section.char_count)
      }
      offset += sec.charCount
    }
    return ''
  }

  async function refreshStatus(sectionIds: string[]) {
    if (sectionIds.length === 0) return

    const res = await translationApi.batchSectionsStatus(sectionIds)
    for (const item of res.data.sections) {
      const sec = sections.value.get(item.id)
      if (sec) {
        sec.status = item.status
        sec.translatedText = item.translated_text ?? null
      }
    }
  }

  function startPolling(novelId: string, chapterId: string) {
    stopPolling()
    _pollingTimer.value = setInterval(async () => {
      const ids = Array.from(sections.value.keys())
      if (ids.length === 0) {
        stopPolling()
        return
      }

      await refreshStatus(ids)

      if (allReady.value) {
        stopPolling()
      }
    }, 3000)
  }

  function stopPolling() {
    if (_pollingTimer.value !== null) {
      clearInterval(_pollingTimer.value)
      _pollingTimer.value = null
    }
  }

  async function retranslateSection(novelId: string, sectionId: string) {
    const res = await translationApi.retranslate({
      novel_id: novelId,
      section_id: sectionId,
    })
    markTranslating(res.data.affected_section_ids)
  }

  async function retranslateSelection(
    novelId: string,
    chapterId: string,
    start: number,
    end: number,
  ) {
    const res = await translationApi.retranslate({
      novel_id: novelId,
      chapter_id: chapterId,
      selection_start: start,
      selection_end: end,
    })
    markTranslating(res.data.affected_section_ids)
  }

  function markTranslating(sectionIds: string[]) {
    for (const id of sectionIds) {
      const sec = sections.value.get(id)
      if (sec) {
        sec.status = 'translating'
        sec.translatedText = null
      }
    }
  }

  async function loadStaleCount(novelId: string) {
    try {
      const res = await translationApi.getStaleSections(novelId)
      staleCount.value = res.data.stale_sections.length
    } catch {
      staleCount.value = 0
    }
  }

  async function retranslateAllStale(novelId: string) {
    try {
      const res = await translationApi.getStaleSections(novelId)
      const ids = res.data.stale_sections.map((s) => s.section_id)
      // Retranslate each stale section
      for (const id of ids) {
        await translationApi.retranslate({ novel_id: novelId, section_id: id })
        markTranslating([id])
      }
    } catch {
      // silently fail
    }
  }

  function dismissBanner() {
    _dismissedBanner.value = true
  }

  return {
    enabled,
    sections,
    staleCount,
    sortedSections,
    allReady,
    showStaleBanner,
    toggle,
    clearSections,
    loadChapterSections,
    startPolling,
    stopPolling,
    retranslateSection,
    retranslateSelection,
    loadStaleCount,
    retranslateAllStale,
    dismissBanner,
  }
})
```

- [ ] **Step 2: Verify build**

Run: `cd web && npm run build`
Expected: PASS (components haven't been updated yet, but the store compiles)

---

### Task 3: Settings Store Cleanup

**Files:**
- Modify: `web/src/stores/settings.ts`

- [ ] **Step 1: Remove translation settings from `stores/settings.ts`**

Remove these lines from the store:
- `const translationModel = ref(...)` and its setter
- `const translationApiMode = ref(...)` and its setter
- Remove both from the return statement

The final file:

```typescript
import { defineStore } from 'pinia'
import { ref } from 'vue'

export const useSettingsStore = defineStore('settings', () => {
  const theme = ref<'light' | 'dark'>(
    (localStorage.getItem('theme') as 'light' | 'dark') ?? 'light',
  )
  const fontSize = ref(Number(localStorage.getItem('fontSize')) || 16)
  const lineHeight = ref(Number(localStorage.getItem('lineHeight')) || 1.8)
  const maxLineWidth = ref(Number(localStorage.getItem('maxLineWidth')) || 720)

  function setTheme(t: 'light' | 'dark') {
    theme.value = t
    localStorage.setItem('theme', t)
    document.documentElement.setAttribute('data-theme', t)
  }

  function setFontSize(size: number) {
    fontSize.value = size
    localStorage.setItem('fontSize', String(size))
  }

  function setLineHeight(h: number) {
    lineHeight.value = h
    localStorage.setItem('lineHeight', String(h))
  }

  function setMaxLineWidth(w: number) {
    maxLineWidth.value = w
    localStorage.setItem('maxLineWidth', String(w))
  }

  function initTheme() {
    document.documentElement.setAttribute('data-theme', theme.value)
  }

  return {
    theme,
    fontSize,
    lineHeight,
    maxLineWidth,
    setTheme,
    setFontSize,
    setLineHeight,
    setMaxLineWidth,
    initTheme,
  }
})
```

- [ ] **Step 2: Verify build**

Run: `cd web && npm run build`
Expected: Will FAIL because `SettingsPage.vue` and `TranslationPanel.vue` reference removed fields. This is expected — Task 8 will fix these.

---

### Task 4: SectionRenderer Component

**Files:**
- Create: `web/src/components/SectionRenderer.vue`
- Read first: `web/src/stores/translation.ts` (from Task 2)

- [ ] **Step 1: Create `SectionRenderer.vue`**

```vue
<template>
  <div
    class="section-block"
    :data-section-idx="section.idx"
    :data-section-id="section.id"
  >
    <div v-if="enabled && section.status === 'ready' && section.translatedText" class="section-translated">
      {{ section.translatedText }}
    </div>
    <div v-else-if="enabled && section.status === 'translating'" class="section-loading">
      <span class="section-source-faded">{{ section.sourceText }}</span>
      <span class="section-indicator">翻译中...</span>
    </div>
    <div v-else class="section-source">
      {{ section.sourceText }}
    </div>
    <button
      v-if="enabled"
      class="section-retranslate-btn"
      title="重新翻译此小节"
      @click.stop="$emit('retranslate', section.id)"
    >⟳</button>
  </div>
</template>

<script setup lang="ts">
import type { SectionData } from '../stores/translation'

defineProps<{
  section: SectionData
  enabled: boolean
}>()

defineEmits<{
  retranslate: [sectionId: string]
}>()
</script>

<style scoped>
.section-block {
  position: relative;
  margin-bottom: 0.5em;
}

.section-block:hover .section-retranslate-btn {
  opacity: 1;
}

.section-translated {
  white-space: pre-wrap;
  word-break: break-word;
  animation: fadeIn 0.3s ease-in;
}

.section-source {
  white-space: pre-wrap;
  word-break: break-word;
}

.section-loading {
  position: relative;
}

.section-source-faded {
  opacity: 0.4;
  white-space: pre-wrap;
  word-break: break-word;
}

.section-indicator {
  position: absolute;
  bottom: 0;
  left: 0;
  right: 0;
  text-align: center;
  font-size: 13px;
  color: var(--color-text-secondary);
  background: linear-gradient(transparent, var(--color-bg));
  padding: 16px 0 4px;
}

.section-retranslate-btn {
  position: absolute;
  top: 0;
  right: -28px;
  opacity: 0;
  background: none;
  border: 1px solid var(--color-border);
  border-radius: 4px;
  padding: 2px 6px;
  cursor: pointer;
  font-size: 12px;
  color: var(--color-text-secondary);
  transition: opacity 0.2s;
}

.section-retranslate-btn:hover {
  color: var(--color-text);
  border-color: var(--color-text-secondary);
}

@keyframes fadeIn {
  from { opacity: 0; }
  to { opacity: 1; }
}
</style>
```

- [ ] **Step 2: Verify build**

Run: `cd web && npm run build`
Expected: PASS

---

### Task 5: SelectionTooltip Component

**Files:**
- Create: `web/src/components/SelectionTooltip.vue`

- [ ] **Step 1: Create `SelectionTooltip.vue`**

```vue
<template>
  <Teleport to="body">
    <div
      v-if="visible"
      class="selection-tooltip"
      :style="{ top: tooltipTop + 'px', left: tooltipLeft + 'px' }"
    >
      <button class="tooltip-btn" @click="handleRetranslate">
        ⟳ 重新翻译
      </button>
    </div>
  </Teleport>
</template>

<script setup lang="ts">
import { ref, onMounted, onUnmounted } from 'vue'

const props = defineProps<{
  novelId: string
  chapterId: string
  chapterSourceText: string
}>()

const emit = defineEmits<{
  retranslateSelection: [start: number, end: number]
}>()

const visible = ref(false)
const tooltipTop = ref(0)
const tooltipLeft = ref(0)
const selectionStart = ref(0)
const selectionEnd = ref(0)

function handleMouseUp() {
  const sel = window.getSelection()
  if (!sel || sel.isCollapsed || !sel.rangeCount) {
    visible.value = false
    return
  }

  const text = sel.toString().trim()
  if (text.length < 20) {
    visible.value = false
    return
  }

  // Find the section-block ancestor of the selection
  const range = sel.getRangeAt(0)
  const container = range.commonAncestorContainer instanceof HTMLElement
    ? range.commonAncestorContainer
    : range.commonAncestorContainer.parentElement

  if (!container) {
    visible.value = false
    return
  }

  // Check if selection is inside the reader content
  const sectionBlock = container.closest('[data-section-id]')
  const sectionsContainer = container.closest('.sections-container')
  if (!sectionBlock || !sectionsContainer) {
    visible.value = false
    return
  }

  // Calculate byte offsets from DOM character offsets
  const charStart = getCharOffset(sectionsContainer, range.startContainer, range.startOffset)
  const charEnd = getCharOffset(sectionsContainer, range.endContainer, range.endOffset)

  if (charStart < 0 || charEnd < 0) {
    visible.value = false
    return
  }

  // Convert character offsets to UTF-8 byte offsets
  const textBeforeStart = props.chapterSourceText.slice(0, charStart)
  const textBeforeEnd = props.chapterSourceText.slice(0, charEnd)
  selectionStart.value = new TextEncoder().encode(textBeforeStart).length
  selectionEnd.value = new TextEncoder().encode(textBeforeEnd).length

  // Position tooltip above selection
  const rect = range.getBoundingClientRect()
  tooltipTop.value = rect.top + window.scrollY - 40
  tooltipLeft.value = rect.left + rect.width / 2 - 60
  visible.value = true
}

function getCharOffset(root: HTMLElement, node: Node, offset: number): number {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT)
  let charCount = 0
  let current: Node | null

  while ((current = walker.nextNode())) {
    if (current === node) {
      return charCount + offset
    }
    charCount += (current.textContent?.length ?? 0)
  }
  return -1
}

function handleRetranslate() {
  emit('retranslateSelection', selectionStart.value, selectionEnd.value)
  visible.value = false
  window.getSelection()?.removeAllRanges()
}

function handleMouseDown(e: MouseEvent) {
  const target = e.target as HTMLElement
  if (!target.closest('.selection-tooltip')) {
    visible.value = false
  }
}

onMounted(() => {
  document.addEventListener('mouseup', handleMouseUp)
  document.addEventListener('mousedown', handleMouseDown)
})

onUnmounted(() => {
  document.removeEventListener('mouseup', handleMouseUp)
  document.removeEventListener('mousedown', handleMouseDown)
})
</script>

<style scoped>
.selection-tooltip {
  position: absolute;
  z-index: 100;
  animation: tooltipIn 0.15s ease-out;
}

.tooltip-btn {
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 6px 14px;
  background: var(--color-bg-secondary);
  border: 1px solid var(--color-border);
  border-radius: 20px;
  font-size: 13px;
  color: var(--color-text);
  cursor: pointer;
  box-shadow: 0 2px 8px rgba(0, 0, 0, 0.15);
  white-space: nowrap;
  transition: background-color 0.15s;
}

.tooltip-btn:hover {
  background: var(--color-border);
}

@keyframes tooltipIn {
  from { opacity: 0; transform: translateY(4px); }
  to { opacity: 1; transform: translateY(0); }
}
</style>
```

- [ ] **Step 2: Verify build**

Run: `cd web && npm run build`
Expected: PASS

---

### Task 6: StaleBanner Component

**Files:**
- Create: `web/src/components/StaleBanner.vue`

- [ ] **Step 1: Create `StaleBanner.vue`**

```vue
<template>
  <div v-if="translationStore.showStaleBanner" class="stale-banner">
    <span class="stale-text">
      术语表已更新，{{ translationStore.staleCount }} 个小节的翻译可能过时
    </span>
    <div class="stale-actions">
      <button class="stale-btn stale-btn-primary" @click="handleRetranslateAll">
        全部重翻译
      </button>
      <button class="stale-btn" @click="translationStore.dismissBanner()">✕</button>
    </div>
  </div>
</template>

<script setup lang="ts">
import { useTranslationStore } from '../stores/translation'

const translationStore = useTranslationStore()
const props = defineProps<{ novelId: string }>()

async function handleRetranslateAll() {
  await translationStore.retranslateAllStale(props.novelId)
  translationStore.dismissBanner()
}
</script>

<style scoped>
.stale-banner {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 10px 16px;
  margin-bottom: 12px;
  background-color: var(--color-bg-secondary);
  border: 1px solid var(--color-border);
  border-radius: 8px;
  font-size: 13px;
}

.stale-text {
  color: var(--color-text-secondary);
}

.stale-actions {
  display: flex;
  align-items: center;
  gap: 8px;
}

.stale-btn {
  background: none;
  border: none;
  cursor: pointer;
  font-size: 13px;
  color: var(--color-text-secondary);
  padding: 4px 8px;
}

.stale-btn-primary {
  color: var(--color-text);
  text-decoration: underline;
}

.stale-btn-primary:hover {
  color: var(--color-primary);
}
</style>
```

- [ ] **Step 2: Verify build**

Run: `cd web && npm run build`
Expected: PASS

---

### Task 7: ReaderPage Integration

**Files:**
- Rewrite: `web/src/pages/ReaderPage.vue`
- Read first: all components from Tasks 4-6, `stores/translation.ts` from Task 2

This is the largest task — rewires the entire reader page to use section-based rendering.

- [ ] **Step 1: Rewrite `ReaderPage.vue`**

```vue
<template>
  <div class="reader-page">
    <TocSidebar
      :toc="reader.toc"
      :currentIdx="reader.currentIdx"
      :isOpen="tocOpen"
      @select="handleTocSelect"
      @close="tocOpen = false"
    />

    <div class="reader-content">
      <div class="reader-toolbar">
        <button class="btn-secondary" @click="tocOpen = !tocOpen">☰</button>
        <h2 class="reader-title">{{ title }}</h2>
        <button
          class="btn-secondary"
          :class="{ active: translationStore.enabled }"
          @click="handleToggleTranslation"
        >译</button>
      </div>

      <ProgressBar :percent="reader.progressPercent()" />

      <StaleBanner v-if="reader.novelId" :novelId="reader.novelId" />

      <div v-if="reader.loading" class="loading">Loading...</div>
      <article
        v-else-if="reader.currentSegment"
        class="reader-text"
        :style="{
          fontSize: settings.fontSize + 'px',
          lineHeight: settings.lineHeight,
          maxWidth: settings.maxLineWidth + 'px',
        }"
      >
        <h3 v-if="reader.currentSegment.title" class="segment-title">
          {{ reader.currentSegment.title }}
        </h3>
        <div class="sections-container" v-if="translationStore.enabled && translationStore.sortedSections.length > 0">
          <SectionRenderer
            v-for="section in translationStore.sortedSections"
            :key="section.id"
            :section="section"
            :enabled="translationStore.enabled"
            @retranslate="handleRetranslateSection"
          />
        </div>
        <div class="segment-body" v-else>
          {{ reader.currentSegment.source_text }}
        </div>
      </article>

      <SelectionTooltip
        v-if="translationStore.enabled && reader.currentSegment"
        :novelId="reader.novelId"
        :chapterId="reader.currentSegment.id"
        :chapterSourceText="reader.currentSegment.source_text"
        @retranslateSelection="handleRetranslateSelection"
      />

      <div class="reader-nav">
        <button
          class="btn-secondary"
          :disabled="reader.currentIdx <= 0"
          @click="navigate(-1)"
        >← Previous</button>
        <span class="nav-info">{{ reader.currentIdx + 1 }} / {{ reader.totalSegments() }}</span>
        <button
          class="btn-secondary"
          :disabled="reader.currentIdx >= reader.totalSegments() - 1"
          @click="navigate(1)"
        >Next →</button>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref, onMounted, onUnmounted, watch } from 'vue'
import { useRoute } from 'vue-router'
import { useReaderStore } from '../stores/reader'
import { useTranslationStore } from '../stores/translation'
import { useSettingsStore } from '../stores/settings'
import TocSidebar from '../components/TocSidebar.vue'
import ProgressBar from '../components/ProgressBar.vue'
import SectionRenderer from '../components/SectionRenderer.vue'
import SelectionTooltip from '../components/SelectionTooltip.vue'
import StaleBanner from '../components/StaleBanner.vue'

const props = defineProps<{ novelId: string }>()
const route = useRoute()
const reader = useReaderStore()
const translationStore = useTranslationStore()
const settings = useSettingsStore()

const title = (route.query.title as string) || 'Untitled'
const tocOpen = ref(false)

let saveTimer: ReturnType<typeof setInterval> | null = null

async function handleTocSelect(idx: number) {
  await reader.loadSegment(idx)
  tocOpen.value = false
  window.scrollTo(0, 0)
  await loadTranslationData()
}

async function navigate(delta: number) {
  await reader.saveProgress()
  if (delta > 0) await reader.nextSegment()
  else await reader.prevSegment()
  window.scrollTo(0, 0)
  await loadTranslationData()
}

async function handleToggleTranslation() {
  translationStore.toggle()
  if (translationStore.enabled && reader.currentSegment) {
    await loadTranslationData()
    await translationStore.loadStaleCount(reader.novelId)
  }
}

async function loadTranslationData() {
  if (!translationStore.enabled || !reader.currentSegment) return
  try {
    await translationStore.loadChapterSections(
      reader.novelId,
      reader.currentSegment.id,
      reader.currentSegment.source_text,
    )
  } catch {
    // Translation data unavailable, reader still works in source-only mode
  }
}

async function handleRetranslateSection(sectionId: string) {
  await translationStore.retranslateSection(reader.novelId, sectionId)
  translationStore.startPolling(reader.novelId, reader.currentSegment!.id)
}

async function handleRetranslateSelection(start: number, end: number) {
  if (!reader.currentSegment) return
  await translationStore.retranslateSelection(
    reader.novelId,
    reader.currentSegment.id,
    start,
    end,
  )
  translationStore.startPolling(reader.novelId, reader.currentSegment.id)
}

onMounted(async () => {
  await reader.resumeReading(props.novelId, title)
  await loadTranslationData()
  saveTimer = setInterval(() => reader.saveProgress(), 3000)
})

onUnmounted(() => {
  reader.saveProgress()
  translationStore.stopPolling()
  if (saveTimer) clearInterval(saveTimer)
})
</script>

<style scoped>
.reader-page {
  display: flex;
  min-height: calc(100vh - var(--header-height));
}

.reader-content {
  flex: 1;
  max-width: var(--max-content-width);
  margin: 0 auto;
  padding: 16px;
  padding-left: 24px;
  padding-right: 16px;
}

.reader-toolbar {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 8px;
}

.reader-title {
  flex: 1;
  font-size: 16px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.reader-text {
  margin: 16px auto;
  padding: 0 8px;
  position: relative;
}

.segment-title {
  font-size: 1.3em;
  margin-bottom: 16px;
  padding-bottom: 8px;
  border-bottom: 1px solid var(--color-border);
}

.segments-container {
  position: relative;
}

.segment-body {
  white-space: pre-wrap;
  word-break: break-word;
}

.reader-nav {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-top: 32px;
  padding: 16px 0;
  border-top: 1px solid var(--color-border);
}

.nav-info {
  font-size: 13px;
  color: var(--color-text-secondary);
}

.loading {
  text-align: center;
  padding: 48px;
  color: var(--color-text-secondary);
}

@media (min-width: 1024px) {
  .reader-page { padding-left: var(--sidebar-width); }
}
</style>
```

- [ ] **Step 2: Verify build**

Run: `cd web && npm run build`
Expected: PASS

---

### Task 8: SettingsPage + Cleanup

**Files:**
- Modify: `web/src/pages/SettingsPage.vue`
- Delete: `web/src/components/TranslationPanel.vue`

- [ ] **Step 1: Remove translation settings from `SettingsPage.vue`**

Delete the entire `<section class="settings-section">` block that contains the Translation heading, API Mode select, and Model input. The final file:

```vue
<template>
  <div class="settings-page">
    <h1>Settings</h1>

    <section class="settings-section">
      <h2>Reading</h2>
      <div class="setting-row">
        <label>Font Size: {{ settings.fontSize }}px</label>
        <input type="range" min="12" max="24" step="1" v-model.number="fontSize" @change="settings.setFontSize(fontSize)" />
      </div>
      <div class="setting-row">
        <label>Line Height: {{ settings.lineHeight }}</label>
        <input type="range" min="1.2" max="2.5" step="0.1" v-model.number="lineHeight" @change="settings.setLineHeight(lineHeight)" />
      </div>
      <div class="setting-row">
        <label>Max Width: {{ settings.maxLineWidth }}px</label>
        <input type="range" min="480" max="1200" step="20" v-model.number="maxWidth" @change="settings.setMaxLineWidth(maxWidth)" />
      </div>
    </section>
  </div>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useSettingsStore } from '../stores/settings'

const settings = useSettingsStore()
const fontSize = ref(settings.fontSize)
const lineHeight = ref(settings.lineHeight)
const maxWidth = ref(settings.maxLineWidth)
</script>

<style scoped>
.settings-page {
  max-width: 600px;
  margin: 0 auto;
  padding: 24px 16px;
}

h1 { margin-bottom: 24px; }

.settings-section {
  margin-bottom: 32px;
  padding: 16px;
  background-color: var(--color-bg-secondary);
  border-radius: 8px;
  border: 1px solid var(--color-border);
}

h2 { font-size: 16px; margin-bottom: 16px; }

.setting-row {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin-bottom: 16px;
}

.setting-row:last-child { margin-bottom: 0; }

label { font-size: 14px; color: var(--color-text-secondary); }

input[type="range"] {
  width: 100%;
  padding: 0;
  border: none;
  background: none;
}

input[type="range"]:focus { outline: none; }
</style>
```

- [ ] **Step 2: Delete `TranslationPanel.vue`**

Run: `rm web/src/components/TranslationPanel.vue`

This file is no longer referenced (ReaderPage.vue in Task 7 removed the import).

- [ ] **Step 3: Verify build**

Run: `cd web && npm run build`
Expected: PASS with no errors

---

### Task 9: Final Verification

**Files:**
- All files from Tasks 1-8

- [ ] **Step 1: Full production build**

Run: `cd web && npm run build`
Expected: PASS, zero TypeScript errors, zero warnings

- [ ] **Step 2: Verify no references to deleted code**

Run: `cd web && grep -r 'TranslationPanel' src/ || echo "OK: no references"`
Run: `cd web && grep -r 'translationModel\|translationApiMode' src/ || echo "OK: no references"`
Run: `cd web && grep -r 'instantTranslate\|/translation/instant' src/ || echo "OK: no references"`
Expected: All three output "OK: no references"

- [ ] **Step 3: Verify all new files exist**

Run: `ls web/src/api/translation.ts web/src/stores/translation.ts web/src/components/SectionRenderer.vue web/src/components/SelectionTooltip.vue web/src/components/StaleBanner.vue`
Expected: All files listed without error

---

## Self-Review

### Spec Coverage

| Spec Requirement | Task |
|---|---|
| API layer rewrite (6 methods) | Task 1 |
| Store layer (sections Map, polling, retranslate) | Task 2 |
| Settings cleanup | Task 3 |
| SectionRenderer (progressive rendering) | Task 4 |
| SelectionTooltip (floating retranslate button) | Task 5 |
| StaleBanner (glossary staleness) | Task 6 |
| ReaderPage integration | Task 7 |
| SettingsPage cleanup + delete TranslationPanel | Task 8 |
| Build verification | Task 9 |

### Placeholder Scan

No TBD, TODO, or "implement later" patterns found.

### Type Consistency

- `SectionData` defined in `stores/translation.ts`, used by `SectionRenderer.vue` via `import type { SectionData }`
- API types defined in `api/translation.ts`, used by store
- `RetranslateResponse.affected_section_ids` → `markTranslating()` correctly references
- `chapterSourceText` prop name consistent between ReaderPage → SelectionTooltip
