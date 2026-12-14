import { defineStore } from 'pinia'
import { ref, computed, nextTick } from 'vue'
import { readerApi } from '../api/reader'
import type { TocItem, ChapterTranslation } from '../types'
import { isReadableStatus } from '../composables/useTranslationStatus'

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

  // 翻译还在进行时刷新各章状态；章节 id 不变，所以不影响正在读的那一章
  async function reloadToc() {
    if (!novelId.value) return
    const res = await readerApi.getToc(novelId.value)
    toc.value = res.data.items
  }

  function isReadable(idx: number): boolean {
    return isReadableStatus(toc.value[idx]?.translation_status)
  }

  // 从 `from` 起往后找第一章已经能读的（translated / qa_failed 都有译文）；找不到返回 null
  function nextReadableIdx(from: number): number | null {
    for (let i = from; i < toc.value.length; i++) {
      if (isReadable(i)) return i
    }
    return null
  }

  // 正在读的这一章现在能不能读：以接口返回的译文为准，没加载过时看目录里的状态
  const currentReadable = computed<boolean>(() => {
    const ch = currentChapter.value
    if (ch) return isReadableStatus(ch.translation_status) || ch.translation_text.trim().length > 0
    return isReadable(currentIdx.value)
  })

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
    const last = Math.max(toc.value.length - 1, 0)
    const saved = Math.min(Math.max(p?.section_idx ?? 0, 0), last)
    // 上次读到的章节还没译出来（或者一打开就停在未译的第 1 章）：直接落到后面第一章能读的
    const jumped = !isReadable(saved)
    await loadChapter(jumped ? (nextReadableIdx(saved) ?? saved) : saved)
    // 换了章节就不恢复滚动位置，那是另一章里的位置
    if (!jumped && p && p.scroll_y > 0 && p.updated_at != null) {
      await nextTick()
      window.scrollTo(0, p.scroll_y)
    }
  }

  async function next() { if (currentIdx.value < toc.value.length - 1) await loadChapter(currentIdx.value + 1) }
  async function prev() { if (currentIdx.value > 0) await loadChapter(currentIdx.value - 1) }

  return { novelId, title, toc, currentChapter, currentIdx, loading, currentReadable,
    loadToc, reloadToc, nextReadableIdx, loadChapter, loadProgress, saveProgress, resume, next, prev }
})
