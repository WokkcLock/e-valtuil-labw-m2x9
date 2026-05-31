<template>
  <div class="reader-page">
    <TocSidebar
      :toc="reader.toc"
      :currentIdx="reader.currentIdx"
      :isOpen="tocOpen"
      :showTranslation="translationStore.enabled"
      @select="handleTocSelect"
      @close="tocOpen = false"
    />

    <div class="reader-content">
      <div class="reader-toolbar">
        <button class="btn-secondary" @click="tocOpen = !tocOpen">☰</button>
        <h2 class="reader-title">{{ title }}</h2>
        <div class="source-lang-area">
          <span v-if="sourceLangLoading" class="source-lang-label source-lang-muted">Detecting...</span>
          <template v-else-if="editingLang">
            <input
              ref="langInputRef"
              v-model="langInput"
              class="lang-input"
              placeholder="e.g. Japanese"
              @keydown.enter="confirmLangEdit"
              @keydown.escape="cancelLangEdit"
              @blur="confirmLangEdit"
            />
          </template>
          <template v-else>
            <button
              v-if="!sourceLanguage"
              class="btn-lang-detect"
              :disabled="sourceLangLoading"
              @click="handleDetectLanguage"
            >Detect Language</button>
            <span v-else class="source-lang-label">
              {{ sourceLanguage }}
              <button class="btn-lang-edit" @click="startLangEdit" title="Edit source language">&#9998;</button>
            </span>
          </template>
        </div>
        <button
          class="btn-translation"
          :class="{ active: translationStore.enabled }"
          @click="handleToggleTranslation"
        >{{ translationStore.enabled ? '译文' : '原文' }}</button>
      </div>

      <ProgressBar :percent="reader.progressPercent()" />

      <StaleBanner v-if="reader.novelId" :novelId="reader.novelId" />

      <div v-if="reader.loading" class="loading">Loading...</div>
      <article
        v-else-if="reader.currentChapter"
        class="reader-text"
        :style="{
          fontSize: settings.fontSize + 'px',
          lineHeight: settings.lineHeight,
          maxWidth: settings.maxLineWidth + 'px',
        }"
      >
        <h3 v-if="displayTitle" class="chapter-title">
          {{ displayTitle }}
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
        <div class="chapter-body" v-else>
          {{ reader.currentChapter.source_text }}
        </div>
      </article>

      <SelectionTooltip
        v-if="translationStore.enabled && reader.currentChapter"
        @retranslateSections="handleRetranslateSections"
      />

      <div class="reader-nav">
        <button
          class="btn-secondary"
          :disabled="reader.currentIdx <= 0"
          @click="navigate(-1)"
        >← Previous</button>
        <span class="nav-info">{{ reader.currentIdx + 1 }} / {{ reader.totalChapters() }}</span>
        <button
          class="btn-secondary"
          :disabled="reader.currentIdx >= reader.totalChapters() - 1"
          @click="navigate(1)"
        >Next →</button>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref, computed, nextTick, onMounted, onUnmounted } from 'vue'
import { useRoute } from 'vue-router'
import { useReaderStore } from '../stores/reader'
import { useTranslationStore } from '../stores/translation'
import { useSettingsStore } from '../stores/settings'
import { translationApi } from '../api/translation'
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

const displayTitle = computed(() => {
  const ch = reader.currentChapter
  if (!ch) return null
  if (translationStore.enabled && ch.translated_title) return ch.translated_title
  return ch.title
})

// Source language state
const sourceLanguage = ref<string | null>(null)
const sourceLangLoading = ref(false)
const editingLang = ref(false)
const langInput = ref('')
const langInputRef = ref<HTMLInputElement | null>(null)

const SAVE_DEBOUNCE_MS = 1000

let saveDebounceTimer: ReturnType<typeof setTimeout> | null = null
let progressDirty = false

// --- Source language methods ---

async function loadSourceLanguage() {
  try {
    const res = await translationApi.getNovelLanguage(props.novelId)
    sourceLanguage.value = res.data.source_language
  } catch {
    sourceLanguage.value = null
  }
}

async function handleDetectLanguage() {
  sourceLangLoading.value = true
  try {
    const res = await translationApi.detectNovelLanguage(props.novelId)
    sourceLanguage.value = res.data.source_language
  } catch {
    // Detection failed, keep null
  } finally {
    sourceLangLoading.value = false
  }
}

function startLangEdit() {
  langInput.value = sourceLanguage.value ?? ''
  editingLang.value = true
  nextTick(() => {
    langInputRef.value?.focus()
    langInputRef.value?.select()
  })
}

async function confirmLangEdit() {
  if (!editingLang.value) return
  const trimmed = langInput.value.trim()
  if (!trimmed) {
    cancelLangEdit()
    return
  }
  editingLang.value = false
  if (trimmed === sourceLanguage.value) return
  sourceLangLoading.value = true
  try {
    const res = await translationApi.updateNovelLanguage(props.novelId, trimmed)
    sourceLanguage.value = res.data.source_language
  } catch {
    // Revert on failure
  } finally {
    sourceLangLoading.value = false
  }
}

function cancelLangEdit() {
  editingLang.value = false
  langInput.value = ''
}

async function handleTocSelect(idx: number) {
  await flushProgressSave()
  await reader.loadChapter(idx)
  tocOpen.value = false
  window.scrollTo(0, 0)
  await loadTranslationData()
  await reader.saveProgress()
}

async function navigate(delta: number) {
  await flushProgressSave()
  if (delta > 0) await reader.nextChapter()
  else await reader.prevChapter()
  window.scrollTo(0, 0)
  await loadTranslationData()
  await reader.saveProgress()
}

async function handleToggleTranslation() {
  translationStore.toggle()
  if (translationStore.enabled && reader.currentChapter) {
    bindTranslationRealtimeHandlers()
    translationStore.connectSSE(reader.novelId)
    await loadTranslationData()
    await translationStore.loadStaleCount(reader.novelId)
    await refreshCurrentTitle()
  } else {
    translationStore.disconnectSSE()
    unbindTranslationRealtimeHandlers()
  }
}

async function refreshCurrentTitle() {
  if (reader.currentChapter) {
    await reader.loadChapter(reader.currentIdx)
  }
}

async function reloadCurrentTranslationSnapshot() {
  await Promise.all([
    reader.loadToc(reader.novelId, title),
    refreshCurrentTitle(),
  ])
  await loadTranslationData()
}

async function loadTranslationData() {
  if (!translationStore.enabled || !reader.currentChapter) return
  try {
    await translationStore.loadChapterSections(
      reader.novelId,
      reader.currentChapter.id,
      reader.currentChapter.source_text,
    )
  } catch {
    // Translation data unavailable, reader still works in source-only mode
  }
}

function clearSaveDebounce() {
  if (saveDebounceTimer) {
    clearTimeout(saveDebounceTimer)
    saveDebounceTimer = null
  }
}

function markProgressDirty() {
  progressDirty = true
  clearSaveDebounce()
  saveDebounceTimer = setTimeout(() => {
    void flushProgressSave()
  }, SAVE_DEBOUNCE_MS)
}

async function flushProgressSave() {
  clearSaveDebounce()
  if (!progressDirty) return

  progressDirty = false
  try {
    await reader.saveProgress()
  } catch {
    progressDirty = true
  }
}

function handleWindowScroll() {
  if (!reader.currentChapter) return
  markProgressDirty()
}

function handlePageHide() {
  void flushProgressSave()
}

function handleVisibilityChange() {
  if (document.visibilityState === 'hidden') {
    void flushProgressSave()
  }
}

function bindTranslationRealtimeHandlers() {
  translationStore.setOnTitleCompleted((payload) => {
    void reader.loadToc(reader.novelId, title)
    if (reader.currentChapter?.id === payload.chapter_id) {
      void refreshCurrentTitle()
    }
  })
  translationStore.setOnStreamReset(() => {
    void reloadCurrentTranslationSnapshot()
  })
  translationStore.setOnJobCompleted(() => {
    void reloadCurrentTranslationSnapshot()
  })
}

function unbindTranslationRealtimeHandlers() {
  translationStore.setOnTitleCompleted(null)
  translationStore.setOnStreamReset(null)
  translationStore.setOnJobCompleted(null)
}

async function handleRetranslateSection(sectionId: string) {
  await translationStore.retranslateSection(reader.novelId, sectionId)
}

async function handleRetranslateSections(sectionIds: string[]) {
  if (!reader.currentChapter) return
  await translationStore.retranslateSections(
    reader.novelId,
    sectionIds,
  )
}

onMounted(async () => {
  await reader.resumeReading(props.novelId, title)
  await Promise.all([loadTranslationData(), loadSourceLanguage()])
  await reader.saveProgress()

  window.addEventListener('scroll', handleWindowScroll, { passive: true })
  window.addEventListener('pagehide', handlePageHide)
  document.addEventListener('visibilitychange', handleVisibilityChange)

  if (translationStore.enabled) {
    bindTranslationRealtimeHandlers()
    translationStore.connectSSE(reader.novelId)
  }
})

onUnmounted(() => {
  window.removeEventListener('scroll', handleWindowScroll)
  window.removeEventListener('pagehide', handlePageHide)
  document.removeEventListener('visibilitychange', handleVisibilityChange)
  clearSaveDebounce()
  void flushProgressSave()
  void reader.saveProgress()
  translationStore.disconnectSSE()
  unbindTranslationRealtimeHandlers()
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

.chapter-title {
  font-size: 1.3em;
  margin-bottom: 16px;
  padding-bottom: 8px;
  border-bottom: 1px solid var(--color-border);
}

.sections-container {
  position: relative;
}

.chapter-body {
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

.source-lang-area {
  display: flex;
  align-items: center;
  flex-shrink: 0;
}

.source-lang-label {
  font-size: 12px;
  color: var(--color-text-secondary);
  display: inline-flex;
  align-items: center;
  gap: 4px;
}

.source-lang-muted {
  opacity: 0.6;
}

.btn-lang-detect {
  font-size: 11px;
  padding: 2px 8px;
  border: 1px solid var(--color-border);
  border-radius: 4px;
  background: transparent;
  color: var(--color-text-secondary);
  cursor: pointer;
  transition: background 0.15s, color 0.15s;
}

.btn-lang-detect:hover:not(:disabled) {
  background: var(--color-border);
  color: var(--color-text);
}

.btn-lang-detect:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.btn-lang-edit {
  background: none;
  border: none;
  padding: 0 2px;
  color: var(--color-text-secondary);
  cursor: pointer;
  font-size: 12px;
  line-height: 1;
  opacity: 0.5;
  transition: opacity 0.15s;
}

.btn-lang-edit:hover {
  opacity: 1;
}

.lang-input {
  font-size: 12px;
  padding: 2px 6px;
  width: 120px;
  border: 1px solid var(--color-border);
  border-radius: 4px;
  background: var(--color-bg);
  color: var(--color-text);
  outline: none;
}

.lang-input:focus {
  border-color: var(--color-primary, #4a90d9);
}

.btn-translation {
  background-color: var(--color-bg-secondary);
  color: var(--color-text-secondary);
  border: 1px solid var(--color-border);
  padding: 4px 14px;
  font-size: 13px;
  font-weight: 600;
  transition: all 0.2s;
  user-select: none;
}

.btn-translation:hover {
  background-color: var(--color-border);
  color: var(--color-text);
}

.btn-translation.active {
  background-color: var(--color-primary);
  color: #fff;
  border-color: var(--color-primary);
}

.btn-translation.active:hover {
  background-color: var(--color-primary-hover);
  border-color: var(--color-primary-hover);
}

@media (min-width: 1024px) {
  .reader-page { padding-left: var(--sidebar-width); }
}
</style>
