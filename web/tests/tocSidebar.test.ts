import { describe, it, expect, beforeEach } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { mount } from '@vue/test-utils'
import TocSidebar from '../src/components/TocSidebar.vue'
import { useReaderStore } from '../src/stores/reader'
import type { TocItem } from '../src/types'

const item = (over: Partial<TocItem>): TocItem => ({
  id: 'c0', chapter_idx: 0, title: '章', source_text_scalar_count: 10,
  translation_status: 'no_translate', chapter_kind: 'story', ...over,
})

function mountWith(items: TocItem[]) {
  setActivePinia(createPinia())
  const reader = useReaderStore()
  reader.toc = items
  return mount(TocSidebar, { global: { stubs: { RouterLink: true } } })
}

describe('TocSidebar：非 story 章节显示为无需翻译', () => {
  it('插画章节（没有译文行）→ 无需翻译 + 空心点', () => {
    const w = mountWith([item({ chapter_kind: 'illustration' })])
    expect(w.find('.ch').attributes('title')).toBe('章 · 无需翻译')
    expect(w.find('.dot').classes()).toContain('skip')
  })

  it('正文章节没有译文 → 未翻译', () => {
    const w = mountWith([item({})])
    expect(w.find('.ch').attributes('title')).toBe('章 · 未翻译')
  })

  it('已译正文章节 → 已译', () => {
    const w = mountWith([item({ translation_status: 'translated' })])
    expect(w.find('.ch').attributes('title')).toBe('章 · 已译')
  })

  it('旧的 skipped 状态仍然显示为无需翻译', () => {
    const w = mountWith([item({ translation_status: 'skipped', chapter_kind: 'story' })])
    expect(w.find('.ch').attributes('title')).toBe('章 · 无需翻译')
  })
})
