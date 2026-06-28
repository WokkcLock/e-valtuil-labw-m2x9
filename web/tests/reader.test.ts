import { describe, it, expect, beforeEach, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'

describe('reader store 进度同步', () => {
  beforeEach(() => { setActivePinia(createPinia()); new MockAdapter(apiClient).reset() })

  it('saveProgress 同 chapter+scroll 跳过上报', async () => {
    vi.resetModules()
    const mock = new MockAdapter(apiClient)
    mock.onGet('/novels/n1/toc').reply(200, { code: 0, message: 'ok', data: { items: [{ id: 'c0', chapter_idx: 0, title: 't', source_text_scalar_count: 10, translation_status: 'translated' }], total: 1 } })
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
    mock.onGet('/novels/n1/toc').reply(200, { code: 0, message: 'ok', data: { items: [{ id: 'c0', chapter_idx: 0, title: 't', source_text_scalar_count: 10, translation_status: 'translated' }], total: 1 } })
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
})
