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
          @click="translationStore.toggle()"
        >译</button>
      </div>

      <ProgressBar :percent="reader.progressPercent()" />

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
        <div class="segment-body">{{ reader.currentSegment.source_text }}</div>
      </article>

      <TranslationPanel />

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
import { ref, onMounted, onUnmounted } from 'vue'
import { useRoute } from 'vue-router'
import { useReaderStore } from '../stores/reader'
import { useTranslationStore } from '../stores/translation'
import { useSettingsStore } from '../stores/settings'
import TocSidebar from '../components/TocSidebar.vue'
import ProgressBar from '../components/ProgressBar.vue'
import TranslationPanel from '../components/TranslationPanel.vue'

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
}

async function navigate(delta: number) {
  await reader.saveProgress()
  if (delta > 0) await reader.nextSegment()
  else await reader.prevSegment()
  window.scrollTo(0, 0)
}

onMounted(async () => {
  await reader.resumeReading(props.novelId, title)
  saveTimer = setInterval(() => reader.saveProgress(), 3000)
})

onUnmounted(() => {
  reader.saveProgress()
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
}

.segment-title {
  font-size: 1.3em;
  margin-bottom: 16px;
  padding-bottom: 8px;
  border-bottom: 1px solid var(--color-border);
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
