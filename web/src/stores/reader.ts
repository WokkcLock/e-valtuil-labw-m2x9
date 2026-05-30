import { defineStore } from 'pinia'
import { ref, nextTick } from 'vue'
import { readerApi, type TocItem, type Chapter, type Progress } from '../api/reader'

export const useReaderStore = defineStore('reader', () => {
  const novelId = ref('')
  const title = ref('')
  const toc = ref<TocItem[]>([])
  const currentChapter = ref<Chapter | null>(null)
  const currentIdx = ref(0)
  const progress = ref<Progress | null>(null)
  const loading = ref(false)

  async function loadToc(id: string, novelTitle: string) {
    novelId.value = id
    title.value = novelTitle
    const res = await readerApi.getToc(id)
    toc.value = res.data.items
  }

  async function loadChapter(idx: number) {
    loading.value = true
    try {
      const res = await readerApi.getChapter(novelId.value, idx)
      currentChapter.value = res.data
      currentIdx.value = idx
    } finally {
      loading.value = false
    }
  }

  async function loadProgress() {
    try {
      const res = await readerApi.getProgress(novelId.value)
      progress.value = res.data
    } catch {
      progress.value = null
    }
  }

  async function saveProgress() {
    if (!currentChapter.value) return
    await readerApi.updateProgress(
      novelId.value,
      currentIdx.value,
      window.scrollY
    )
  }

  async function resumeReading(id: string, novelTitle: string) {
    await loadToc(id, novelTitle)
    await loadProgress()
    const startIdx = progress.value?.chapter_index ?? 0
    const savedOffset = progress.value?.scroll_y ?? 0
    await loadChapter(startIdx)

    if (savedOffset > 0) {
      await nextTick()
      window.scrollTo(0, savedOffset)
    }
  }

  async function nextChapter() {
    if (currentIdx.value < toc.value.length - 1) {
      await loadChapter(currentIdx.value + 1)
    }
  }

  async function prevChapter() {
    if (currentIdx.value > 0) {
      await loadChapter(currentIdx.value - 1)
    }
  }

  const totalChapters = () => toc.value.length
  const progressPercent = () => {
    if (toc.value.length === 0) return 0
    return Math.round(((currentIdx.value + 1) / toc.value.length) * 100)
  }

  return {
    novelId, title, toc, currentChapter, currentIdx, progress, loading,
    loadToc, loadChapter, loadProgress, saveProgress, resumeReading,
    nextChapter, prevChapter, totalChapters, progressPercent,
  }
})
