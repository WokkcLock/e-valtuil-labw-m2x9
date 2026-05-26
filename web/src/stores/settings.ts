import { defineStore } from 'pinia'
import { ref } from 'vue'
import { translationApi } from '../api/translation'

export const useSettingsStore = defineStore('settings', () => {
  const theme = ref<'light' | 'dark'>(
    (localStorage.getItem('theme') as 'light' | 'dark') ?? 'light',
  )
  const fontSize = ref(Number(localStorage.getItem('fontSize')) || 16)
  const lineHeight = ref(Number(localStorage.getItem('lineHeight')) || 1.8)
  const maxLineWidth = ref(Number(localStorage.getItem('maxLineWidth')) || 720)

  // Translation settings (synced with backend)
  const translationTargetLanguage = ref(localStorage.getItem('translationTargetLanguage') || 'Chinese Simplified')
  const translationExtraParams = ref(localStorage.getItem('translationExtraParams') || '{}')
  const translationSettingsLoaded = ref(false)

  function setTheme(t: 'light' | 'dark') {
    theme.value = t
    localStorage.setItem('theme', t)
    document.documentElement.setAttribute('data-theme', t)
  }

  function setFontSize(size: number) {
    fontSize.value = size
    localStorage.setItem('fontSize', String(size))
  }

  function setLineHeight(h: number) {
    lineHeight.value = h
    localStorage.setItem('lineHeight', String(h))
  }

  function setMaxLineWidth(w: number) {
    maxLineWidth.value = w
    localStorage.setItem('maxLineWidth', String(w))
  }

  function initTheme() {
    document.documentElement.setAttribute('data-theme', theme.value)
  }

  async function loadTranslationSettings() {
    if (translationSettingsLoaded.value) return
    try {
      const resp = await translationApi.getTranslationSettings()
      const data = resp.data.data
      translationTargetLanguage.value = data.target_language
      translationExtraParams.value = JSON.stringify(data.extra_params, null, 2)
      localStorage.setItem('translationTargetLanguage', data.target_language)
      localStorage.setItem('translationExtraParams', translationExtraParams.value)
      translationSettingsLoaded.value = true
    } catch {
      // Use defaults from localStorage
    }
  }

  async function saveTranslationSettings() {
    try {
      const extraParams = JSON.parse(translationExtraParams.value)
      const resp = await translationApi.updateTranslationSettings({
        target_language: translationTargetLanguage.value,
        extra_params: extraParams,
      })
      const data = resp.data.data
      translationTargetLanguage.value = data.target_language
      translationExtraParams.value = JSON.stringify(data.extra_params, null, 2)
      localStorage.setItem('translationTargetLanguage', data.target_language)
      localStorage.setItem('translationExtraParams', translationExtraParams.value)
    } catch (e) {
      console.error('Failed to save translation settings:', e)
      throw e
    }
  }

  return {
    theme,
    fontSize,
    lineHeight,
    maxLineWidth,
    translationTargetLanguage,
    translationExtraParams,
    translationSettingsLoaded,
    setTheme,
    setFontSize,
    setLineHeight,
    setMaxLineWidth,
    initTheme,
    loadTranslationSettings,
    saveTranslationSettings,
  }
})
