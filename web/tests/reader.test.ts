import { describe, it, expect, beforeEach, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'

const tocItem = { id: 'c0', chapter_idx: 0, title: 't', source_text_scalar_count: 10, translation_status: 'translated', chapter_kind: 'story' }

describe('reader store 进度同步', () => {
  beforeEach(() => { setActivePinia(createPinia()); new MockAdapter(apiClient).reset() })

  it('saveProgress 同 chapter+scroll 跳过上报', async () => {
    vi.resetModules()
    const mock = new MockAdapter(apiClient)
    mock.onGet('/novels/n1/toc').reply(200, { code: 0, message: 'ok', data: { pipeline: 'bootstrap_qa', items: [tocItem], total: 1 } })
    mock.onGet('/novels/n1/progress').reply(200, { code: 0, message: 'ok', data: { novel_id: 'n1', section_idx: 0, scroll_y: 100, updated_at: 1 } })
    const { useReaderStore } = await import('../src/stores/reader')
    const r = useReaderStore()
    await r.loadToc('n1', '书名')
    await r.loadProgress()
    await r.saveProgress({ scrollY: 100 }) // 与已保存一致
    const puts = mock.history.put
    expect(puts.length).toBe(0)
  })

  it('saveProgress scroll 变化触发上报', async () => {
    vi.resetModules()
    const mock = new MockAdapter(apiClient)
    mock.onGet('/novels/n1/toc').reply(200, { code: 0, message: 'ok', data: { pipeline: 'bootstrap_qa', items: [tocItem], total: 1 } })
    mock.onGet('/novels/n1/progress').reply(200, { code: 0, message: 'ok', data: { novel_id: 'n1', section_idx: 0, scroll_y: 100, updated_at: 1 } })
    mock.onPut('/novels/n1/progress').reply(200, { code: 0, message: 'ok', data: null })
    const { useReaderStore } = await import('../src/stores/reader')
    const r = useReaderStore()
    await r.loadToc('n1', '书名')
    await r.loadProgress()
    await r.saveProgress({ scrollY: 250 })
    const puts = mock.history.put
    expect(puts.length).toBe(1)
  })

  it('switching_pipeline_reloads_toc_and_keeps_progress', async () => {
    const mock = new MockAdapter(apiClient)
    const tocPipelines: (string | undefined)[] = []
    mock.onGet('/novels/n1/toc').reply((c) => {
      tocPipelines.push(c.params?.pipeline)
      return [200, { code: 0, message: 'ok', data: { pipeline: c.params?.pipeline ?? 'bootstrap_qa', items: [tocItem], total: 1 } }]
    })
    mock.onGet('/translation/chapter/c0').reply((c) => [200, { code: 0, message: 'ok', data: { id: 'c0', chapter_idx: 0, title: 't', translation_text: 'x', total_chapters: 1, translation_status: 'translated', chapter_kind: 'story', pipeline_name: c.params?.pipeline ?? 'bootstrap_qa' } }])
    const { useReaderStore } = await import('../src/stores/reader')
    const r = useReaderStore()
    await r.resume('n1', '书名', 'bootstrap_qa')
    expect(r.pipeline).toBe('bootstrap_qa')
    expect(tocPipelines).toEqual(['bootstrap_qa'])
    expect(r.currentIdx).toBe(0)
    mock.history.get.length = 0

    await r.switchPipeline('jsonl_window')

    expect(tocPipelines.slice(1)).toEqual(['jsonl_window'])
    expect(r.pipeline).toBe('jsonl_window')
    expect(r.toc).toHaveLength(1)
    expect(r.currentIdx).toBe(0)
    await r.loadChapter(0)
    expect(mock.history.get.some(h => h.url === '/translation/chapter/c0' && h.params?.pipeline === 'jsonl_window')).toBe(true)
  })

  it('resume 不指定流水线时交给服务端选，并沿用服务端返回的那条', async () => {
    const mock = new MockAdapter(apiClient)
    const tocPipelines: (string | undefined)[] = []
    mock.onGet('/novels/n1/toc').reply((c) => {
      tocPipelines.push(c.params?.pipeline)
      return [200, { code: 0, message: 'ok', data: { pipeline: 'jsonl_window', items: [tocItem], total: 1 } }]
    })
    mock.onGet('/translation/chapter/c0').reply(() => [200, { code: 0, message: 'ok', data: { id: 'c0', chapter_idx: 0, title: 't', translation_text: 'x', total_chapters: 1, translation_status: 'translated', chapter_kind: 'story', pipeline_name: 'jsonl_window' } }])
    const { useReaderStore } = await import('../src/stores/reader')
    const r = useReaderStore()
    await r.resume('n1', '书名')
    expect(tocPipelines).toEqual([undefined])
    expect(r.pipeline).toBe('jsonl_window')
    await r.reloadToc()
    expect(tocPipelines[1]).toBe('jsonl_window')
  })
})