import { describe, it, expect, beforeEach } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { mount } from '@vue/test-utils'
import ReaderContent from '../src/components/ReaderContent.vue'
import type { ChapterTranslation } from '../src/types'

const chapter = (over: Partial<ChapterTranslation>): ChapterTranslation => ({
  id: 'c0', chapter_idx: 0, title: '章', translation_text: '', total_chapters: 1,
  translation_status: 'no_translate', pipeline_name: 'bootstrap_qa', chapter_kind: 'story', ...over,
})

function mountWith(ch: ChapterTranslation | null) {
  setActivePinia(createPinia())
  return mount(ReaderContent, { props: { chapter: ch }, global: { stubs: { RouterLink: true } } })
}

describe('ReaderContent：非 story 章节显示为不需要翻译', () => {
  it('插画章节（没有译文行）→ 本章不需要翻译', () => {
    const w = mountWith(chapter({ chapter_kind: 'illustration' }))
    expect(w.find('.empty').text()).toContain('本章不需要翻译')
    expect(w.find('.empty').text()).not.toContain('本章尚未翻译')
  })

  it('正文章节没有译文 → 本章尚未翻译', () => {
    const w = mountWith(chapter({}))
    expect(w.find('.empty').text()).toContain('本章尚未翻译')
  })

  it('旧的 skipped 状态仍然显示为不需要翻译', () => {
    const w = mountWith(chapter({ translation_status: 'skipped', chapter_kind: 'story' }))
    expect(w.find('.empty').text()).toContain('本章不需要翻译')
  })
})
