import { describe, it, expect } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { mount } from '@vue/test-utils'
import { h, render } from 'vue'
import ReaderContent from '../src/components/ReaderContent.vue'
import ChapterDoc from '../src/components/ChapterDoc.vue'
import { useReaderStore } from '../src/stores/reader'
import { renderMicroMarkup } from '../src/utils/microMarkup'
import type { ChapterTranslation, RenderBlock, RenderDoc } from '../src/types'

const block = (over: Partial<RenderBlock>): RenderBlock => ({
  idx: 0, type: 'paragraph', level: null, quote_group: null, style: null,
  asset: null, width: null, height: null, layout: null, source_html: '原文', translation_html: null, absorbed: false, ...over
})
const doc = (over: Partial<RenderDoc>): RenderDoc => ({
  schema_version: 1, kind: 'story', title: '章', translated_title: null, translated: false, blocks: [], footnotes: [], ...over
})
const chapter = (over: Partial<ChapterTranslation>): ChapterTranslation => ({
  id: 'c0', chapter_idx: 0, title: '章', translation_text: '', total_chapters: 1,
  translation_status: 'no_translate', pipeline_name: 'bootstrap_qa', chapter_kind: 'story', ...over
})

// toc：目录里第 2 章已译，未译章底部才有「看下一章已译」可点
const toc = [0, 1].map(i => ({ id: `c${i}`, chapter_idx: i, title: null, source_text_scalar_count: 1, translation_status: i === 1 ? 'translated' : 'no_translate', chapter_kind: 'story' }))

function mountWith(ch: ChapterTranslation | null) {
  setActivePinia(createPinia())
  useReaderStore().toc = toc
  return mount(ReaderContent, { props: { chapter: ch }, global: { stubs: { RouterLink: true } } })
}

describe('ReaderContent：旧后端（没有 doc）', () => {
  it('插画章节（没有译文行）→ 本章不需要翻译', () => {
    const w = mountWith(chapter({ chapter_kind: 'illustration' }))
    expect(w.find('.empty').text()).toContain('本章不需要翻译')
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

describe('ReaderContent：结构保持文档', () => {
  it('插画章节直接显示插画，不出现未翻译占位', () => {
    const w = mountWith(chapter({ chapter_kind: 'illustration', doc: doc({ kind: 'illustration', blocks: [
      block({ type: 'illustration', asset: 'asset_0001.jpg', width: 800, height: 1200, layout: 'full_page', source_html: '插画说明' }),
    ] }) }))
    const img = w.find('img')
    expect(img.attributes('src')).toBe('/api/v1/novels//assets/asset_0001.jpg')
    expect(img.attributes('width')).toBe('800')
    expect(w.find('figcaption').text()).toBe('插画说明')
    expect(w.find('.ch-notice').exists()).toBe(false)
    expect(w.find('.empty').exists()).toBe(false)
  })

  it('未译的正文章节显示原文 + 提示，并保留「看下一章已译」入口', () => {
    const w = mountWith(chapter({ doc: doc({ blocks: [block({ source_html: '第一段' }), block({ idx: 1, type: 'scene_break', style: 'blank' })] }) }))
    expect(w.find('.doc-para').text()).toBe('第一段')
    expect(w.find('.doc-break').text()).toBe('＊ ＊ ＊')
    expect(w.find('.ch-notice').text()).toContain('尚未翻译')
    expect(w.find('.empty').text()).toContain('看下一章已译')
  })

  it('已译章节默认显示译文；顶栏把 mode 切到原文就显示原文，换章后要求切回译文', async () => {
    const translated = chapter({
      translation_text: '译文', translation_status: 'translated',
      doc: doc({ translated: true, translated_title: '译章', blocks: [block({ source_html: '原文<em>强调</em>', translation_html: '<strong>译文</strong>' })] }),
    })
    const w = mountWith(translated)
    expect(w.find('.doc-title').text()).toBe('译章')
    expect(w.find('.doc-para').html()).toContain('<strong>译文</strong>')
    expect(w.find('.ch-notice').exists()).toBe(false)

    await w.setProps({ mode: 'source' })
    expect(w.find('.doc-title').text()).toBe('章')
    expect(w.find('.doc-para').html()).toContain('<em>强调</em>')

    // 换到另一章：开关在父组件手里，这里只能发 update:mode 让它回到译文
    await w.setProps({ chapter: chapter({ id: 'c9', doc: doc({ translated: true, blocks: [block({ translation_html: '第二章' })] }) }) })
    expect(w.emitted('update:mode')!.at(-1)).toEqual(['translation'])
  })

  it('n:m 并入的块看译文时藏起来，看原文时原位出现；脚注列表随模式切换', async () => {
    const w = mountWith(chapter({ doc: doc({ translated: true, blocks: [
      block({ source_html: '源一', translation_html: '合一<sup data-fn="1">1</sup>' }),
      block({ idx: 1, source_html: '源二', absorbed: true }),
    ], footnotes: [{ id: '1', source_html: '原注', translation_html: '译注' }] }) }))
    const paras = () => w.findAll('.doc-para').map(p => p.text())
    expect(paras()).toEqual(['合一1'])
    expect(w.find('.doc-notes').text()).toContain('译注')
    expect(w.find('li#fn-1').exists()).toBe(true)
    await w.setProps({ mode: 'source' })
    expect(paras()).toEqual(['源一', '源二'])
    expect(w.find('.doc-notes').text()).toContain('原注')
  })

  it('标题按级别渲染，标题文字也走微标记', () => {
    setActivePinia(createPinia())
    const w = mount(ChapterDoc, { props: { novelId: 'n1', mode: 'source', doc: doc({ title: 'T', blocks: [
      block({ type: 'heading', level: 2, source_html: '小节<strong>名</strong>' }),
    ] }) } })
    expect(w.find('.doc-heading').element.tagName).toBe('H3')
    expect(w.find('.doc-heading strong').text()).toBe('名')
  })
})

describe('renderMicroMarkup', () => {
  it('名单外的标签当文字，实体解码，ruby 保留结构', () => {
    const html = 'a &lt;script&gt;x&lt;/script&gt; <ruby>鳩<rt>はと</rt></ruby> &amp; y'
    const div = document.createElement('div')
    render(h('p', renderMicroMarkup(html)), div)
    expect(div.textContent).toBe('a <script>x</script> 鳩はと & y')
    expect(div.querySelector('script')).toBeNull()
    expect(div.querySelector('ruby rt')?.textContent).toBe('はと')
  })

  it('未闭合的标签不丢内容', () => {
    const div = document.createElement('div')
    render(h('p', renderMicroMarkup('<em>没关')), div)
    expect(div.innerHTML).toBe('<p><em>没关</em></p>')
  })
})