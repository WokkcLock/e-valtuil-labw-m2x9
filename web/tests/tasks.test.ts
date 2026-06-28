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

  it('bootstrap: 相同 novel_id 取最新 created_at 为权威，done/failed 收录但不轮询', async () => {
    const { useTasksStore } = await import('../src/stores/tasks')
    const tasks = useTasksStore()
    // n1 有两条历史 job（旧 failed、新 done），n2 一条 running
    mock.onGet('/tasks/page').reply(200, { code: 0, message: 'ok', data: {
      page: 1, per_page: 100, total: 3,
      items: [
        { job_id: 'j1old', novel_id: 'n1', status: 'failed', created_at: 100 },
        { job_id: 'j1new', novel_id: 'n1', status: 'done', created_at: 300 },
        { job_id: 'j2', novel_id: 'n2', status: 'running', created_at: 200 },
      ],
    }})
    // done 的 j1new 不应被轮询；running 的 j2 会被轮询
    mock.onGet('/tasks/j1new').reply(200, { code: 0, message: 'ok', data: done('j1new', 'n1', 10) })
    mock.onGet('/tasks/j2').reply(200, { code: 0, message: 'ok', data: { job_id: 'j2', status: 'running', novel_id: 'n2', progress: { sections: { total: 5, translated: 1 } } } })

    await tasks.bootstrap()
    // n1 权威是 created_at=300 的 j1new（done），覆盖了 100 的 failed
    expect(tasks.statusOf('n1')).toBe('done')
    // n2 running
    expect(tasks.statusOf('n2')).toBe('running')

    await vi.advanceTimersByTimeAsync(3001)
    const urls = mock.history.get.map(h => h.url)
    expect(urls).toContain('/tasks/j2')        // active → 启动轮询
    expect(urls).not.toContain('/tasks/j1new') // done → 不轮询
  })
})
