import { defineStore } from 'pinia'
import { ref } from 'vue'
import { translationApi, type TranslationResult } from '../api/translation'

export const useTranslationStore = defineStore('translation', () => {
  const enabled = ref(false)
  const translating = ref(false)
  const currentTranslation = ref<TranslationResult | null>(null)
  const translations = ref<Map<string, TranslationResult>>(new Map())

  async function translate(
    novelId: string,
    chapterId: string,
    sourceText: string,
    model?: string
  ) {
    translating.value = true
    try {
      const res = await translationApi.instantTranslate({
        novel_id: novelId,
        chapter_or_page_id: chapterId,
        range_start: 0,
        range_end: sourceText.length,
        source_text: sourceText,
        model,
      })
      currentTranslation.value = res.data
      translations.value.set(chapterId, res.data)
      return res.data
    } finally {
      translating.value = false
    }
  }

  function toggle() {
    enabled.value = !enabled.value
    if (!enabled.value) {
      currentTranslation.value = null
    }
  }

  return { enabled, translating, currentTranslation, translations, translate, toggle }
})
