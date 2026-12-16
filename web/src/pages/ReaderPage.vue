<template>
  <div class="reader-layout">
    <TocSidebar @select="onSelectChapter" />
    <main class="reader-main">
      <!-- 这本书有多条流水线的译文时可以换着读；换的是目录和正文的出处，阅读进度不动 -->
      <div v-if="translations.length > 1" class="reader-bar">
        <span>流水线</span>
        <select :value="reader.pipeline" @change="onSwitchPipeline">
          <option v-for="name in translations" :key="name" :value="name">{{ pipelineLabel(name) }}</option>
        </select>
      </div>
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
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import { useReaderStore } from '../stores/reader'
import { isActive, useTasksStore } from '../stores/tasks'
import { usePipelinesStore } from '../stores/pipelines'
import { novelsApi } from '../api/novels'
import type { NovelDetail } from '../types'
import { isReadableStatus } from '../composables/useTranslationStatus'
import { pipelineLabel } from '../composables/useTaskDisplay'
import TocSidebar from '../components/TocSidebar.vue'
import ReaderContent from '../components/ReaderContent.vue'
import ChapterNav from '../components/ChapterNav.vue'

const route = useRoute()
const reader = useReaderStore()
const tasks = useTasksStore()
const pipelines = usePipelinesStore()
const novelId = route.params.novelId as string
let scrollTimer: ReturnType<typeof setTimeout> | null = null
const detail = ref<NovelDetail | null>(null)
// 有译文的流水线
// 有译文的流水线
const translations = computed(() => (detail.value?.translations ?? []).filter(t => t.chapter_translated > 0).map(t => t.pipeline_name))

async function onSelectChapter(idx: number) {
  await reader.loadChapter(idx)
  window.scrollTo(0, 0)
}
async function onPrev() { await reader.prev(); window.scrollTo(0, 0); await reader.saveProgress({ force: true }) }
async function onNext() { await reader.next(); window.scrollTo(0, 0); await reader.saveProgress({ force: true }) }

// 换一条流水线读：目录按新流水线重拉；正在读的这一章在那边还没译出来就跳到后面第一章能读的
async function onSwitchPipeline(e: Event) {
  await reader.switchPipeline((e.target as HTMLSelectElement).value)
  const idx = reader.currentIdx
  const target = isReadableStatus(reader.toc[idx]?.translation_status) ? idx : reader.nextReadableIdx(idx) ?? idx
  await reader.loadChapter(target)
  window.scrollTo(0, 0)
}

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
  // 按书卡上选的流水线读（没选过就是有译文的那条 / 上次用的）
  await pipelines.load()
  const res = await novelsApi.get(novelId)
  detail.value = res.data
  // 读哪条流水线：书卡上选过的优先，否则是有译文的那条（和书卡一样，不该逼人先重译）
  await reader.resume(novelId, res.data.title, pipelines.selected(novelId, translations.value[0]) ?? '')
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
.reader-bar { display: flex; justify-content: flex-end; align-items: center; gap: 6px; margin-bottom: 12px; font-size: 12px; color: var(--ink-soft); }
.reader-bar select { padding: 4px 6px; font-size: 12px; }
.loading { text-align: center; color: var(--ink-soft); padding: 80px 0; }
</style>
