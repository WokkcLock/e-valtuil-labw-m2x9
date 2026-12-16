<template>
  <div class="reader-layout">
    <TocSidebar :open="tocOpen" @select="onSelectChapter" @close="tocOpen = false" />
    <main class="reader-main">
      <!-- 顶栏：左边是返回书架 + 目录入口（都只有手机，桌面在侧栏里）和本章出处，右边是流水线 / 原文译文切换 / 字体 -->
      <div class="reader-bar">
        <router-link to="/" class="back-link">‹ 书架</router-link>
        <button class="menu-btn" title="目录" @click="tocOpen = true">☰ 目录</button>
        <span class="ch-meta" :title="sourceLine">{{ sourceLine }}</span>
        <span class="bar-right">
          <!-- 这本书有多条流水线的译文时可以换着读；换的是目录和正文的出处，阅读进度不动 -->
          <template v-if="translations.length > 1">
            <span class="pipe-label">流水线</span>
            <select :value="reader.pipeline" @change="onSwitchPipeline">
              <option v-for="name in translations" :key="name" :value="name">{{ pipelineLabel(name) }}</option>
            </select>
          </template>
          <!-- 原文与译文都在同一次响应里，切换只是换显示，不重新请求 -->
          <button v-if="reader.currentChapter?.doc?.translated" class="btn-toggle" @click="toggleMode">
            {{ mode === 'translation' ? '看原文' : '看译文' }}
          </button>
          <ReaderSettings />
        </span>
      </div>
      <div v-if="reader.loading" class="loading">加载中…</div>
      <template v-else-if="reader.currentChapter">
        <ReaderContent v-model:mode="mode" :chapter="reader.currentChapter" />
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
import ReaderSettings from '../components/ReaderSettings.vue'

const route = useRoute()
const reader = useReaderStore()
const tasks = useTasksStore()
const pipelines = usePipelinesStore()
const novelId = route.params.novelId as string
let scrollTimer: ReturnType<typeof setTimeout> | null = null
const detail = ref<NovelDetail | null>(null)
// 手机上目录是抽屉，这里记它开没开
const tocOpen = ref(false)
// 看原文还是看译文：按钮在顶栏，显示在 ReaderContent 里，所以状态放在这里往下传
const mode = ref<'source' | 'translation'>('translation')
function toggleMode() { mode.value = mode.value === 'translation' ? 'source' : 'translation' }
// 有译文的流水线
const translations = computed(() => (detail.value?.translations ?? []).filter(t => t.chapter_translated > 0).map(t => t.pipeline_name))

// 译文来源与质量提示：换过流水线重译时，一眼能看出这一章是谁译的（没译文时不说「来自」）
const sourceLine = computed(() => {
  const chapter = reader.currentChapter
  if (!chapter) return ''
  const parts: string[] = []
  const translated = chapter.doc ? chapter.doc.translated : chapter.translation_text.trim().length > 0
  if (chapter.pipeline_name && translated) parts.push(`译文来自 ${pipelineLabel(chapter.pipeline_name)}`)
  if (chapter.translation_status === 'qa_failed') parts.push('本章未通过质量检查，译文可能有误')
  return parts.join(' · ')
})

async function onSelectChapter(idx: number) {
  tocOpen.value = false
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
.reader-main { flex: 1; min-width: 0; padding: 40px 32px 80px; }
/* 顶栏和正文同宽居中，字号 / 页宽跟着阅读设置走 */
.reader-bar { display: flex; align-items: center; gap: 10px; max-width: var(--reader-max-width); margin: 0 auto 12px; font-size: 12px; color: var(--muted); }
.ch-meta { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.bar-right { display: flex; align-items: center; gap: 6px; margin-left: auto; flex-shrink: 0; }
.reader-bar select { max-width: 150px; padding: 4px 6px; font-size: 12px; }
.btn-toggle { font-size: 12px; padding: 3px 10px; border: 1px solid var(--border); border-radius: 999px; background: transparent; color: var(--ink-soft); cursor: pointer; white-space: nowrap; }
.btn-toggle:hover { border-color: var(--accent); color: var(--accent); }
.menu-btn { display: none; }
.back-link { display: none; }
.loading { text-align: center; color: var(--ink-soft); padding: 80px 0; }

/* 手机：顶栏钉在顶部，多一个目录入口；正文留出底部章节导航的高度 */
@media (max-width: 768px) {
  .reader-main { padding: 0 16px 96px; }
  .reader-bar { position: sticky; top: 0; z-index: 20; max-width: none; margin: 0 -16px 12px; padding: 8px 12px;
    background: var(--paper); border-bottom: 1px solid var(--border); gap: 8px; }
  .menu-btn { display: inline-flex; align-items: center; gap: 4px; padding: 4px 8px; font-size: 13px; }
  .back-link { display: inline-flex; padding: 4px 8px 4px 0; font-size: 13px; color: var(--ink-soft); }
  .pipe-label { display: none; }
  .reader-bar select { max-width: 120px; }
}
</style>
