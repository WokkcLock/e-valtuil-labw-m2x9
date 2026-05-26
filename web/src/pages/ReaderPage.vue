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
import { ref, nextTick, onMounted, onUnmounted } from 'vue'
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

// Source language state
const sourceLanguage = ref<string | null>(null)
const sourceLangLoading = ref(false)
const editingLang = ref(false)
const langInput = ref('')
const langInputRef = ref<HTMLInputElement | null>(null)

let saveTimer: ReturnType<typeof setInterval> | null = null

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
  translationStore.startPolling(reader.novelId, reader.currentSegment!.id)
}

onMounted(async () => {
  await reader.resumeReading(props.novelId, title)
  await Promise.all([loadTranslationData(), loadSourceLanguage()])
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

.sections-container {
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

@media (min-width: 1024px) {
  .reader-page { padding-left: var(--sidebar-width); }
}
</style>
