<template>
  <div class="reader-layout">
    <TocSidebar @select="onSelectChapter" />
    <main class="reader-main">
      <div v-if="reader.loading" class="loading">加载中…</div>
      <template v-else-if="reader.currentChapter">
        <ReaderContent :chapter="reader.currentChapter" />
        <ChapterNav @prev="onPrev" @next="onNext" />
      </template>
    </main>
  </div>
</template>

<script setup lang="ts">
import { onMounted, onUnmounted } from 'vue'
import { useRoute } from 'vue-router'
import { useReaderStore } from '../stores/reader'
import { novelsApi } from '../api/novels'
import TocSidebar from '../components/TocSidebar.vue'
import ReaderContent from '../components/ReaderContent.vue'
import ChapterNav from '../components/ChapterNav.vue'

const route = useRoute()
const reader = useReaderStore()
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

onMounted(async () => {
  // 滚动发生在 window（正文撑开整页），监听 window scroll 触发 debounce 上报进度
  window.addEventListener('scroll', onScroll, { passive: true })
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
