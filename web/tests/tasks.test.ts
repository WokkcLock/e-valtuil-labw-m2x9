import { describe, it, expect, beforeEach, vi, afterEach } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'
import type { TaskDetail } from '../src/types'

vi.useFakeTimers()

const done = (jid: string, nid: string, t: number): TaskDetail => ({
  job_id: jid, status: 'done', novel_id: nid, progress: { sections: { total: t, translated: t } },
})

describe('tasks store 轮询状态机', () => {
  let mock: MockAdapter
  beforeEach(() => {
    setActivePinia(createPinia())
    mock = new MockAdapter(apiClient)
  })
  afterEach(() => { vi.clearAllTimers() })

  it('startTranslation 后开始轮询，done 时停止', async () => {
    const { useTasksStore } = await import('../src/stores/tasks')
    const tasks = useTasksStore()
    mock.onPost('/tasks').reply(200, { code: 0, message: 'ok', data: { job_id: 'j1', status: 'queued' } })
    let calls = 0
    mock.onGet('/tasks/j1').reply(() => {
      calls++
      return [200, { code: 0, message: 'ok', data: calls >= 2 ? done('j1', 'n1', 10) : { job_id: 'j1', status: 'translating', novel_id: 'n1', progress: { sections: { total: 10, translated: 5 } } } }]
    })

    await tasks.startTranslation('n1')
    expect(tasks.statusOf('n1')).toBe('translating')

    await vi.advanceTimersByTimeAsync(3001) // 第1次轮询 → translating
    expect(tasks.statusOf('n1')).toBe('translating')
    const pollingCountAfterFirst = mock.history.get.length

    await vi.advanceTimersByTimeAsync(3001) // 第2次轮询 → done
    expect(tasks.statusOf('n1')).toBe('done')

    const before = mock.history.get.length
    await vi.advanceTimersByTimeAsync(6002)
    expect(mock.history.get.length).toBe(before) // done 后不再轮询
  })

  it('stopAllPolling 清除所有计时器', async () => {
    const { useTasksStore } = await import('../src/stores/tasks')
    const tasks = useTasksStore()
    mock.onPost('/tasks').reply(200, { code: 0, message: 'ok', data: { job_id: 'j2', status: 'queued' } })
    mock.onGet('/tasks/j2').reply(200, { code: 0, message: 'ok', data: { job_id: 'j2', status: 'running', novel_id: 'n2', progress: { sections: { total: 5, translated: 1 } } } })
    await tasks.startTranslation('n2')
    tasks.stopAllPolling()
    const before = mock.history.get.length
    await vi.advanceTimersByTimeAsync(10000)
    expect(mock.history.get.length).toBe(before)
  })
})
