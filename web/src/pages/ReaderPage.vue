<template>
  <div class="reader-layout">
    <TocSidebar @select="onSelectChapter" />
    <main class="reader-main">
      <div v-if="reader.loading" class="loading">加载中…</div>
      <template v-else-if="reader.currentChapter">
        <ReaderContent :chapter="reader.currentChapter" />
        <ChapterNav @prev="onPrev" @next="onNext" />
      </template>
      <div v-else class="loading">这本书还没有章节</div>
    </main>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, watch } from 'vue'
import { useRoute } from 'vue-router'
import { useReaderStore } from '../stores/reader'
import { isActive, useTasksStore } from '../stores/tasks'
import { novelsApi } from '../api/novels'
import { isReadableStatus } from '../composables/useTranslationStatus'
import TocSidebar from '../components/TocSidebar.vue'
import ReaderContent from '../components/ReaderContent.vue'
import ChapterNav from '../components/ChapterNav.vue'

const route = useRoute()
const reader = useReaderStore()
const tasks = useTasksStore()
const novelId = route.params.novelId as string
let scrollTimer: ReturnType<typeof setTimeout> | null = null

async function onSelectChapter(idx: number) {
  await reader.loadChapter(idx)
  window.scrollTo(0, 0)
}
async function onPrev() { await reader.prev(); window.scrollTo(0, 0); await reader.saveProgress({ force: true }) }
async function onNext() { await reader.next(); window.scrollTo(0, 0); await reader.saveProgress({ force: true }) }

function onScroll() {
  if (scrollTimer) clearTimeout(scrollTimer)
  scrollTimer = setTimeout(() => reader.saveProgress(), 500)
}

// 这本书的任务每有进展（状态变化、进度推进）就刷新一次目录，让章节圆点跟着翻译走
const jobTick = computed(() => {
  const job = tasks.jobOf(novelId)
  if (!job || !isActive(job.status)) return ''
  return `${job.status}:${job.progress.done}:${job.updated_at}`
})
watch(jobTick, () => { void reader.reloadToc() })

// 正在读的这一章刚被译出来：目录状态已变，但手里的章节正文还是「未翻译」，重新取一次
watch(
  () => reader.toc[reader.currentIdx]?.translation_status,
  (status, before) => {
    if (status !== before && isReadableStatus(status) && !reader.currentReadable) {
      void reader.loadChapter(reader.currentIdx)
    }
  },
)

onMounted(async () => {
  // 滚动发生在 window（正文撑开整页），监听 window scroll 触发 debounce 上报进度
  window.addEventListener('scroll', onScroll, { passive: true })
  // 任务轮询跨页面存活；直接打开阅读器（刷新页面）时在这里补上
  void tasks.bootstrap()
  const detail = await novelsApi.get(novelId)
  await reader.resume(novelId, detail.data.title)
})
onUnmounted(() => {
  window.removeEventListener('scroll', onScroll)
  if (scrollTimer) clearTimeout(scrollTimer)
  reader.saveProgress({ force: true })
})
</script>

<style scoped>
.reader-layout { display: flex; min-height: 100vh; }
.reader-main { flex: 1; padding: 40px 32px 80px; }
.loading { text-align: center; color: var(--ink-soft); padding: 80px 0; }
</style>
