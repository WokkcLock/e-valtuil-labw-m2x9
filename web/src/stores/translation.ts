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

function sliceByUnicodeScalars(chars: string[], start: number, end: number): string {
  return chars.slice(start, end).join('')
}

export const useTranslationStore = defineStore('translation', () => {
  const enabled = ref(false)
  const sections = ref<Map<string, SectionData>>(new Map())
  const staleCount = ref(0)
  const _pollingTimer = ref<ReturnType<typeof setInterval> | null>(null)
  const _dismissedBanner = ref(false)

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
    stopPolling()
  }

  async function loadChapterSections(
    novelId: string,
    chapterId: string,
    chapterSourceText: string,
  ) {
    sections.value.clear()
    stopPolling()

    const res = await translationApi.getSections(novelId, chapterId)
    const { sections: sectionList } = res.data

    const ids: string[] = []
    for (const s of sectionList) {
      ids.push(s.id)
      sections.value.set(s.id, {
        id: s.id,
        idx: s.chapter_index,
        sourceTextScalarCount: s.source_text_scalar_count,
        status: s.translation_status,
        translatedText: null,
        sourceText: '',
      })
    }

    // Compute source texts by accumulating Unicode scalar offsets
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

    if (!allReady.value) {
      startPolling(novelId, chapterId)
    }
  }

  async function refreshStatus(sectionIds: string[]) {
    if (sectionIds.length === 0) return

    const res = await translationApi.batchSectionsStatus(sectionIds)
    for (const item of res.data.sections) {
      const sec = sections.value.get(item.id)
      if (sec) {
        sec.status = item.status
        sec.translatedText = item.translated_text ?? null
      }
    }
  }

  function startPolling(_novelId: string, _chapterId: string) {
    stopPolling()
    _pollingTimer.value = setInterval(async () => {
      const ids = Array.from(sections.value.keys())
      if (ids.length === 0) {
        stopPolling()
        return
      }

      await refreshStatus(ids)

      if (allReady.value) {
        stopPolling()
      }
    }, 3000)
  }

  function stopPolling() {
    if (_pollingTimer.value !== null) {
      clearInterval(_pollingTimer.value)
      _pollingTimer.value = null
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
    startPolling,
    stopPolling,
    retranslateSection,
    retranslateSections,
    loadStaleCount,
    retranslateAllStale,
    dismissBanner,
  }
})
