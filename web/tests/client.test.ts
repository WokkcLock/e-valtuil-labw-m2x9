import { describe, it, expect, beforeEach, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import axios from 'axios'
import MockAdapter from 'axios-mock-adapter'

// 被测：拦截器逻辑。client.ts 导出 default axios 实例 + 命名导出 setToastSink。
import apiClient, { setToastSink } from '../src/api/client'

describe('api/client interceptors', () => {
  let mock: MockAdapter
  beforeEach(() => {
    setActivePinia(createPinia())
    mock = new MockAdapter(apiClient)
  })

  it('解包成功响应：返回 data.data', async () => {
    mock.onGet('/x').reply(200, { code: 0, message: 'ok', data: { v: 42 } })
    const res = await apiClient.get('/x')
    expect(res.data).toEqual({ v: 42 })
  })

  it('code !== 0 时 reject 成 ApiError', async () => {
    mock.onGet('/x').reply(200, { code: 40400, message: 'not found', data: null })
    await expect(apiClient.get('/x')).rejects.toMatchObject({ code: 40400, message: 'not found' })
  })

  it('网络错误 reject 且触发 toast', async () => {
    const sink = vi.fn()
    setToastSink(sink)
    mock.onGet('/x').networkError()
    await expect(apiClient.get('/x')).rejects.toMatchObject({ status: 0 })
    expect(sink).toHaveBeenCalledWith('网络异常')
  })
})
