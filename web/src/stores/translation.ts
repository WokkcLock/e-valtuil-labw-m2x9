import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import { translationApi } from '../api/translation'

export interface SectionData {
  id: string
  chapterIndex: number
  sourceTextScalarCount: number
  status: 'ready' | 'translating' | 'none'
  translatedText: string | null
  sourceText: string
}

interface TitleCompletedEvent {
  chapter_id: string
}

interface StreamResetEvent {
  reason?: string
}

interface JobCompletedEvent {
  job_id: string
  status: string
}

function sliceByUnicodeScalars(chars: string[], start: number, end: number): string {
  return chars.slice(start, end).join('')
}

export const useTranslationStore = defineStore('translation', () => {
  const enabled = ref(false)
  const sections = ref<Map<string, SectionData>>(new Map())
  const staleCount = ref(0)
  const _dismissedBanner = ref(false)
  const _eventSource = ref<EventSource | null>(null)
  const _onStreamReset = ref<((payload: StreamResetEvent) => void) | null>(null)
  const _onTitleCompleted = ref<((payload: TitleCompletedEvent) => void) | null>(null)
  const _onJobCompleted = ref<((payload: JobCompletedEvent) => void) | null>(null)

  const sortedSections = computed(() =>
    Array.from(sections.value.values()).sort((a, b) => a.chapterIndex - b.chapterIndex),
  )

  const allReady = computed(() => {
    if (sections.value.size === 0) return true
    return Array.from(sections.value.values()).every((s) => s.status === 'ready')
  })

  const showStaleBanner = computed(
    () => enabled.value && staleCount.value > 0 && !_dismissedBanner.value,
  )

  function toggle() {
    enabled.value = !enabled.value
    if (!enabled.value) {
      clearSections()
    }
  }

  function clearSections() {
    sections.value.clear()
  }

  // --- SSE ---

  function connectSSE(novelId: string) {
    disconnectSSE()
    const es = new EventSource(`/api/v1/translation/events?novel_id=${encodeURIComponent(novelId)}`)

    es.addEventListener('section_completed', (e) => {
      try {
        const data = JSON.parse(e.data)
        refreshStatus(data.section_id ? [data.section_id] : []).catch(() => {})
      } catch {}
    })

    es.addEventListener('title_completed', (e) => {
      try {
        const data = JSON.parse(e.data) as TitleCompletedEvent
        _onTitleCompleted.value?.(data)
      } catch {}
    })

    es.addEventListener('job_progress', () => {
      // reserved for future progress UI
    })

    es.addEventListener('stream_reset', (e) => {
      try {
        const data = JSON.parse(e.data) as StreamResetEvent
        _onStreamReset.value?.(data)
      } catch {
        _onStreamReset.value?.({})
      }
    })

    es.addEventListener('job_completed', (e) => {
      try {
        const data = JSON.parse(e.data) as JobCompletedEvent
        if (
          (data.status === 'done' || data.status === 'failed') &&
          Array.from(sections.value.values()).some((section) => section.status === 'translating')
        ) {
          _onJobCompleted.value?.(data)
        }
      } catch {}
    })

    es.onopen = () => {
      _onStreamReset.value?.({ reason: 'reconnected' })
    }

    _eventSource.value = es
  }

  function disconnectSSE() {
    if (_eventSource.value) {
      _eventSource.value.close()
      _eventSource.value = null
    }
  }

  function setOnTitleCompleted(callback: ((payload: TitleCompletedEvent) => void) | null) {
    _onTitleCompleted.value = callback
  }

  function setOnStreamReset(callback: ((payload: StreamResetEvent) => void) | null) {
    _onStreamReset.value = callback
  }

  function setOnJobCompleted(callback: ((payload: JobCompletedEvent) => void) | null) {
    _onJobCompleted.value = callback
  }

  // --- Data loading ---

  async function loadChapterSections(
    novelId: string,
    chapterId: string,
    chapterSourceText: string,
  ) {
    sections.value.clear()

    const res = await translationApi.getSections(novelId, chapterId)
    const { sections: sectionList } = res.data

    const ids: string[] = []
    for (const s of sectionList) {
      ids.push(s.id)
      sections.value.set(s.id, {
        id: s.id,
        chapterIndex: s.chapter_index,
        sourceTextScalarCount: s.source_text_scalar_count,
        status: s.translation_status,
        translatedText: null,
        sourceText: '',
      })
    }

    const sorted = Array.from(sections.value.values()).sort((a, b) => a.chapterIndex - b.chapterIndex)
    const chapterChars = Array.from(chapterSourceText)
    let offset = 0
    for (const sec of sorted) {
      sec.sourceText = sliceByUnicodeScalars(
        chapterChars,
        offset,
        offset + sec.sourceTextScalarCount,
      )
      offset += sec.sourceTextScalarCount
    }

    if (ids.length > 0) {
      await refreshStatus(ids)
    }
  }

  async function refreshStatus(sectionIds: string[]) {
    if (sectionIds.length === 0) return

    const res = await translationApi.batchSectionsStatus(sectionIds)
    for (const item of res.data.sections) {
      const sec = sections.value.get(item.id)
      if (sec) {
        // Preserve 'translating' status — API only returns 'ready'|'none'
        if (item.status === 'ready' || sec.status !== 'translating') {
          sec.status = item.status
        }
        sec.translatedText = item.translated_text ?? null
      }
    }
  }

  async function retranslateSection(novelId: string, sectionId: string) {
    const res = await translationApi.retranslate({
      novel_id: novelId,
      section_ids: [sectionId],
    })
    markTranslating(res.data.affected_section_ids)
  }

  async function retranslateSections(
    novelId: string,
    sectionIds: string[],
  ) {
    if (sectionIds.length === 0) return
    const res = await translationApi.retranslate({
      novel_id: novelId,
      section_ids: sectionIds,
    })
    markTranslating(res.data.affected_section_ids)
  }

  function markTranslating(sectionIds: string[]) {
    for (const id of sectionIds) {
      const sec = sections.value.get(id)
      if (sec) {
        sec.status = 'translating'
        sec.translatedText = null
      }
    }
  }

  async function loadStaleCount(novelId: string) {
    try {
      const res = await translationApi.getStaleSections(novelId)
      staleCount.value = res.data.stale_sections.length
    } catch {
      staleCount.value = 0
    }
  }

  async function retranslateAllStale(novelId: string) {
    try {
      const res = await translationApi.getStaleSections(novelId)
      const ids = res.data.stale_sections.map((s) => s.section_id)
      for (const id of ids) {
        await translationApi.retranslate({ novel_id: novelId, section_ids: [id] })
        markTranslating([id])
      }
    } catch {
      // silently fail
    }
  }

  function dismissBanner() {
    _dismissedBanner.value = true
  }

  return {
    enabled,
    sections,
    staleCount,
    sortedSections,
    allReady,
    showStaleBanner,
    toggle,
    clearSections,
    loadChapterSections,
    connectSSE,
    disconnectSSE,
    setOnTitleCompleted,
    setOnStreamReset,
    setOnJobCompleted,
    retranslateSection,
    retranslateSections,
    loadStaleCount,
    retranslateAllStale,
    dismissBanner,
  }
})
