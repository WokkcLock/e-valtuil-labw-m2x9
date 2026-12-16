import { reactive, watch } from 'vue'

export type PageWidth = 'narrow' | 'medium' | 'wide'
export interface ReaderSettings {
  fontSize: number
  lineHeight: number
  pageWidth: PageWidth
}

export const FONT_SIZE = { min: 14, max: 26, step: 1, default: 17 } as const
export const LINE_HEIGHT = { min: 1.5, max: 2.5, step: 0.1, default: 2.0 } as const
export const PAGE_WIDTHS: Record<PageWidth, number> = { narrow: 560, medium: 720, wide: 880 }
export const PAGE_WIDTH_LABELS: Record<PageWidth, string> = { narrow: '窄', medium: '中', wide: '宽' }

const DEFAULTS: ReaderSettings = { fontSize: FONT_SIZE.default, lineHeight: LINE_HEIGHT.default, pageWidth: 'medium' }
const STORAGE_KEY = 'reader-settings'

export function clampFontSize(value: number): number {
  return Math.min(FONT_SIZE.max, Math.max(FONT_SIZE.min, Math.round(value)))
}

export function clampLineHeight(value: number): number {
  const rounded = Math.round(value * 10) / 10
  return Math.min(LINE_HEIGHT.max, Math.max(LINE_HEIGHT.min, rounded))
}

/** 读出来的设置缺字段或是坏值时回默认值，不让一条坏数据把阅读器弄坏 */
export function normalizeSettings(raw: unknown): ReaderSettings {
  const r = (raw && typeof raw === 'object' ? raw : {}) as Record<string, unknown>
  return {
    fontSize: typeof r.fontSize === 'number' && Number.isFinite(r.fontSize) ? clampFontSize(r.fontSize) : DEFAULTS.fontSize,
    lineHeight: typeof r.lineHeight === 'number' && Number.isFinite(r.lineHeight) ? clampLineHeight(r.lineHeight) : DEFAULTS.lineHeight,
    pageWidth: r.pageWidth === 'narrow' || r.pageWidth === 'medium' || r.pageWidth === 'wide' ? r.pageWidth : DEFAULTS.pageWidth,
  }
}

function loadSettings(): ReaderSettings {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    return raw ? normalizeSettings(JSON.parse(raw)) : { ...DEFAULTS }
  } catch {
    return { ...DEFAULTS }
  }
}

/** 写进 CSS 变量：.reader-text / .ch-nav 吃这些变量，渲染侧不用知道设置的存在 */
export function applySettings(s: ReaderSettings) {
  const style = document.documentElement.style
  style.setProperty('--reader-font-size', `${s.fontSize}px`)
  style.setProperty('--reader-line-height', String(s.lineHeight))
  style.setProperty('--reader-max-width', `${PAGE_WIDTHS[s.pageWidth]}px`)
}

let singleton: ReaderSettings | null = null

/** 全应用共用一份；任何地方改了都会立刻生效并持久化 */
export function useReaderSettings(): ReaderSettings {
  if (!singleton) {
    const state = reactive(loadSettings()) as ReaderSettings
    applySettings(state)
    watch(state, s => {
      applySettings(s)
      try { localStorage.setItem(STORAGE_KEY, JSON.stringify(s)) } catch { /* 隐私模式下存不了：只在本页生效 */ }
    }, { deep: true })
    singleton = state
  }
  return singleton
}

export function resetSettings() {
  Object.assign(useReaderSettings(), DEFAULTS)
}

export function stepFontSize(s: ReaderSettings, dir: 1 | -1) {
  s.fontSize = clampFontSize(s.fontSize + dir * FONT_SIZE.step)
}

export function stepLineHeight(s: ReaderSettings, dir: 1 | -1) {
  s.lineHeight = clampLineHeight(Math.round((s.lineHeight + dir * LINE_HEIGHT.step) * 10) / 10)
}

/** 测试用：丢掉单例，下一次 useReaderSettings 重新从 localStorage 读 */
export function __resetReaderSettingsSingleton() {
  singleton = null
}