import { defineStore } from 'pinia'
import { ref, nextTick } from 'vue'
import { readerApi } from '../api/reader'
import type { TocItem, ChapterTranslation } from '../types'

export const useReaderStore = defineStore('reader', () => {
  const novelId = ref('')
  const title = ref('')
  const toc = ref<TocItem[]>([])
  const currentChapter = ref<ChapterTranslation | null>(null)
  const currentIdx = ref(0)
  const loading = ref(false)
  const lastSavedIdx = ref<number | null>(null)
  const lastSavedScroll = ref<number | null>(null)

  async function loadToc(id: string, t: string) {
    novelId.value = id; title.value = t
    const res = await readerApi.getToc(id)
    toc.value = res.data.items
  }

  async function loadChapter(idx: number) {
    const item = toc.value[idx]
    if (!item) return
    loading.value = true
    try {
      const res = await readerApi.getChapterTranslation(item.id)
      currentChapter.value = res.data
      currentIdx.value = idx
    } finally { loading.value = false }
  }

  async function loadProgress() {
    try {
      const res = await readerApi.getProgress(novelId.value)
      lastSavedIdx.value = res.data.section_idx
      lastSavedScroll.value = res.data.updated_at != null ? res.data.scroll_y : null
      return res.data
    } catch { return null }
  }

  async function saveProgress(opts: { scrollY?: number; force?: boolean } = {}) {
    const scrollY = opts.scrollY ?? window.scrollY
    const idx = currentIdx.value
    if (!opts.force && lastSavedIdx.value === idx && lastSavedScroll.value === scrollY) return
    await readerApi.updateProgress(novelId.value, idx, scrollY)
    lastSavedIdx.value = idx
    lastSavedScroll.value = scrollY
  }

  async function resume(id: string, t: string) {
    await loadToc(id, t)
    const p = await loadProgress()
    await loadChapter(p?.section_idx ?? 0)
    if (p && p.scroll_y > 0 && p.updated_at != null) {
      await nextTick()
      window.scrollTo(0, p.scroll_y)
    }
  }

  async function next() { if (currentIdx.value < toc.value.length - 1) await loadChapter(currentIdx.value + 1) }
  async function prev() { if (currentIdx.value > 0) await loadChapter(currentIdx.value - 1) }

  return { novelId, title, toc, currentChapter, currentIdx, loading,
    loadToc, loadChapter, loadProgress, saveProgress, resume, next, prev }
})
