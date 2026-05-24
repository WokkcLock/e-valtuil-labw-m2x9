import { defineStore } from 'pinia'
import { ref, nextTick } from 'vue'
import { readerApi, type TocItem, type Segment, type Progress } from '../api/reader'

export const useReaderStore = defineStore('reader', () => {
  const novelId = ref('')
  const title = ref('')
  const toc = ref<TocItem[]>([])
  const currentSegment = ref<Segment | null>(null)
  const currentIdx = ref(0)
  const progress = ref<Progress | null>(null)
  const loading = ref(false)

  async function loadToc(id: string, novelTitle: string) {
    novelId.value = id
    title.value = novelTitle
    const res = await readerApi.getToc(id)
    toc.value = res.data.items
  }

  async function loadSegment(idx: number) {
    loading.value = true
    try {
      const res = await readerApi.getSegment(novelId.value, idx)
      currentSegment.value = res.data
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
    if (!currentSegment.value) return
    await readerApi.updateProgress(
      novelId.value,
      currentIdx.value,
      window.scrollY
    )
  }

  async function resumeReading(id: string, novelTitle: string) {
    await loadToc(id, novelTitle)
    await loadProgress()
    const startIdx = progress.value?.chapter_or_page_idx ?? 0
    const savedOffset = progress.value?.offset_in_segment ?? 0
    await loadSegment(startIdx)

    if (savedOffset > 0) {
      await nextTick()
      window.scrollTo(0, savedOffset)
    }
  }

  async function nextSegment() {
    if (currentIdx.value < toc.value.length - 1) {
      await loadSegment(currentIdx.value + 1)
    }
  }

  async function prevSegment() {
    if (currentIdx.value > 0) {
      await loadSegment(currentIdx.value - 1)
    }
  }

  const totalSegments = () => toc.value.length
  const progressPercent = () => {
    if (toc.value.length === 0) return 0
    return Math.round(((currentIdx.value + 1) / toc.value.length) * 100)
  }

  return {
    novelId, title, toc, currentSegment, currentIdx, progress, loading,
    loadToc, loadSegment, loadProgress, saveProgress, resumeReading,
    nextSegment, prevSegment, totalSegments, progressPercent,
  }
})
