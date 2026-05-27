import { defineStore } from 'pinia'
import { ref } from 'vue'

export const useSettingsStore = defineStore('settings', () => {
  const theme = ref<'light' | 'dark'>(
    (localStorage.getItem('theme') as 'light' | 'dark') ?? 'light',
  )
  const fontSize = ref(Number(localStorage.getItem('fontSize')) || 16)
  const lineHeight = ref(Number(localStorage.getItem('lineHeight')) || 1.8)
  const maxLineWidth = ref(Number(localStorage.getItem('maxLineWidth')) || 720)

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

  return {
    theme,
    fontSize,
    lineHeight,
    maxLineWidth,
    setTheme,
    setFontSize,
    setLineHeight,
    setMaxLineWidth,
    initTheme,
  }
})
