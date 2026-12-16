import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { nextTick } from 'vue'
import {
  FONT_SIZE, LINE_HEIGHT, PAGE_WIDTHS, __resetReaderSettingsSingleton, applySettings, clampFontSize, clampLineHeight,
  normalizeSettings, resetSettings, stepFontSize, stepLineHeight, useReaderSettings,
} from '../src/stores/readerSettings'

// 新版 Node 自带一个全局 localStorage，vitest 的 jsdom 环境不覆盖已存在的全局：自己放一个内存版
const storage = new Map<string, string>()
vi.stubGlobal('localStorage', {
  getItem: (key: string) => storage.get(key) ?? null,
  setItem: (key: string, value: string) => { storage.set(key, String(value)) },
  removeItem: (key: string) => { storage.delete(key) },
  clear: () => storage.clear(),
} as Storage)

const root = document.documentElement
beforeEach(() => {
  storage.clear()
  __resetReaderSettingsSingleton()
  root.style.removeProperty('--reader-font-size')
  root.style.removeProperty('--reader-line-height')
  root.style.removeProperty('--reader-max-width')
})
afterEach(() => __resetReaderSettingsSingleton())

describe('normalizeSettings：坏数据回默认，越界夹回范围', () => {
  it('空 / 非对象 → 全部默认', () => {
    expect(normalizeSettings(null)).toEqual({ fontSize: 17, lineHeight: 2, pageWidth: 'medium' })
    expect(normalizeSettings('x')).toEqual({ fontSize: 17, lineHeight: 2, pageWidth: 'medium' })
    expect(normalizeSettings({})).toEqual({ fontSize: 17, lineHeight: 2, pageWidth: 'medium' })
  })

  it('合法值原样保留', () => {
    expect(normalizeSettings({ fontSize: 20, lineHeight: 1.8, pageWidth: 'wide' })).toEqual({ fontSize: 20, lineHeight: 1.8, pageWidth: 'wide' })
  })

  it('越界夹回范围，未知页宽回 medium，非数字回默认', () => {
    expect(normalizeSettings({ fontSize: 99, lineHeight: 1, pageWidth: 'huge' })).toEqual({ fontSize: 26, lineHeight: 1.5, pageWidth: 'medium' })
    expect(normalizeSettings({ fontSize: 'big', lineHeight: NaN })).toEqual({ fontSize: 17, lineHeight: 2, pageWidth: 'medium' })
  })

  it('clamp 函数取整到步长', () => {
    expect(clampFontSize(17.6)).toBe(18)
    expect(clampFontSize(2)).toBe(FONT_SIZE.min)
    expect(clampLineHeight(1.77)).toBe(1.8)
    expect(clampLineHeight(9)).toBe(LINE_HEIGHT.max)
  })
})

describe('useReaderSettings：一份状态，改了立刻进 CSS 变量并持久化', () => {
  it('第一次读 localStorage，并写进 --reader-* 变量', () => {
    storage.set('reader-settings', JSON.stringify({ fontSize: 21, lineHeight: 1.6, pageWidth: 'narrow' }))
    const s = useReaderSettings()
    expect(s).toMatchObject({ fontSize: 21, lineHeight: 1.6, pageWidth: 'narrow' })
    expect(root.style.getPropertyValue('--reader-font-size')).toBe('21px')
    expect(root.style.getPropertyValue('--reader-line-height')).toBe('1.6')
    expect(root.style.getPropertyValue('--reader-max-width')).toBe(`${PAGE_WIDTHS.narrow}px`)
  })

  it('没有存过就是默认值；改了之后变量和 localStorage 都跟着变', async () => {
    const s = useReaderSettings()
    expect(root.style.getPropertyValue('--reader-max-width')).toBe(`${PAGE_WIDTHS.medium}px`)

    s.pageWidth = 'wide'
    stepFontSize(s, 1)
    stepLineHeight(s, -1)
    await nextTick()

    expect(root.style.getPropertyValue('--reader-max-width')).toBe(`${PAGE_WIDTHS.wide}px`)
    expect(root.style.getPropertyValue('--reader-font-size')).toBe('18px')
    expect(root.style.getPropertyValue('--reader-line-height')).toBe('1.9')
    expect(JSON.parse(storage.get('reader-settings')!)).toEqual({ fontSize: 18, lineHeight: 1.9, pageWidth: 'wide' })
  })

  it('两次拿到的是同一个对象', () => {
    expect(useReaderSettings()).toBe(useReaderSettings())
  })

  it('步进到头就停；恢复默认回到 17 / 2.0 / medium', async () => {
    const s = useReaderSettings()
    s.fontSize = FONT_SIZE.max
    s.lineHeight = LINE_HEIGHT.min
    stepFontSize(s, 1)
    stepLineHeight(s, -1)
    expect(s.fontSize).toBe(FONT_SIZE.max)
    expect(s.lineHeight).toBe(LINE_HEIGHT.min)

    resetSettings()
    await nextTick()
    expect(s).toEqual({ fontSize: 17, lineHeight: 2, pageWidth: 'medium' })
    expect(root.style.getPropertyValue('--reader-font-size')).toBe('17px')
  })

  it('applySettings 只动这三个变量', () => {
    applySettings({ fontSize: 19, lineHeight: 2.2, pageWidth: 'wide' })
    expect(root.style.getPropertyValue('--reader-font-size')).toBe('19px')
    expect(root.style.getPropertyValue('--reader-line-height')).toBe('2.2')
    expect(root.style.getPropertyValue('--reader-max-width')).toBe(`${PAGE_WIDTHS.wide}px`)
  })
})
