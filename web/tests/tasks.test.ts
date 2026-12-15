import { describe, it, expect, beforeEach, vi, afterEach } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'
import type { TaskDetail, TaskListItem } from '../src/types'
import { envelope, job, started } from './factories'

vi.useFakeTimers()

const detail = (over: Partial<TaskDetail> = {}): TaskDetail =>
  job({ created_at: 100, updated_at: 100, ...over })

const item = (over: Partial<TaskListItem>): TaskListItem => ({
  novel_title: null, ...detail({ created_at: 0, updated_at: 0, progress: { unit: 'block', done: 0, total: 0 } }), ...over,
})

const nowSec = () => Math.floor(Date.now() / 1000)

describe('tasks store：发起任务与轮询', () => {
  let mock: MockAdapter
  beforeEach(() => {
    setActivePinia(createPinia())
    mock = new MockAdapter(apiClient)
  })
  afterEach(() => { vi.clearAllTimers() })

  it('start 带上模式与流水线；之后开始轮询，任务结束就停', async () => {
    const tasks = await import('../src/stores/tasks').then(m => m.useTasksStore())
    mock.onPost('/tasks').reply(() => envelope(started({ pipeline_name: 'jsonl_window' })))
    let calls = 0
    mock.onGet('/tasks/j1').reply(() => {
      calls++
      return envelope(calls >= 2 ? detail({ status: 'done', progress: { unit: 'block', done: 10, total: 10 } })
        : detail({ status: 'running' }))
    })

    await tasks.start('n1', { pipeline: 'jsonl_window', mode: 'translate' })
    expect(JSON.parse(mock.history.post[0].data)).toEqual({ novel_id: 'n1', pipeline_name: 'jsonl_window', mode: 'translate' })
    expect(tasks.statusOf('n1')).toBe('queued')
    expect(tasks.pipelineOf('n1')).toBe('jsonl_window', '翻译任务用的流水线就是现有译文的来源')

    await vi.advanceTimersByTimeAsync(3001) // 第1次轮询 → translating，带回了进度
    expect(tasks.statusOf('n1')).toBe('running')

    await vi.advanceTimersByTimeAsync(3001) // 第2次轮询 → done
    expect(tasks.statusOf('n1')).toBe('done')

    const before = mock.history.get.length
    await vi.advanceTimersByTimeAsync(6002)
    expect(mock.history.get.length).toBe(before) // 结束后不再轮询
  })

  it('所选流水线总是作为 pipeline_name 发送；流水线动作（如预分析）不会被记成译文的来源', async () => {
    const tasks = await import('../src/stores/tasks').then(m => m.useTasksStore())
    mock.onPost('/tasks').reply(() => envelope(started({ mode: 'bootstrap' })))

    await tasks.start('n1', { pipeline: 'bootstrap_qa', mode: 'bootstrap' })
    expect(JSON.parse(mock.history.post[0].data)).toEqual({ novel_id: 'n1', pipeline_name: 'bootstrap_qa', mode: 'bootstrap' })
    expect(tasks.jobOf('n1')?.mode).toBe('bootstrap')
    expect(tasks.pipelineOf('n1')).toBeUndefined()
  })

  it('isActive：只有 queued / running 算活跃，阶段名不算状态', async () => {
    const { isActive } = await import('../src/stores/tasks')
    expect(isActive('queued')).toBe(true)
    expect(isActive('running')).toBe(true)
    expect(isActive('done')).toBe(false)
    expect(isActive('bootstrap')).toBe(false)
    expect(isActive(undefined)).toBe(false)
  })

  it('同一本书的重复点击只发出一次请求', async () => {
    const tasks = await import('../src/stores/tasks').then(m => m.useTasksStore())
    mock.onPost('/tasks').reply(() => envelope(started()))

    const [a, b] = await Promise.all([
      tasks.start('n1', { pipeline: 'jsonl_window', mode: 'translate' }),
      tasks.start('n1', { pipeline: 'jsonl_window', mode: 'translate' }),
    ])
    expect(mock.history.post.length).toBe(1)
    expect([a, b].filter(Boolean)).toHaveLength(1)
    expect(tasks.isStarting('n1')).toBe(false)
  })

  it('cancel 调取消接口、把书卡上的任务标为已取消并停止轮询', async () => {
    const tasks = await import('../src/stores/tasks').then(m => m.useTasksStore())
    mock.onPost('/tasks').reply(() => envelope(started({ status: 'running' })))
    mock.onPost('/tasks/j1/cancel').reply(() => envelope(null))
    mock.onGet('/tasks/j1').reply(() => envelope(detail()))
    await tasks.start('n1', { pipeline: 'jsonl_window', mode: 'translate' })

    await tasks.cancel('n1')

    expect(mock.history.post.some(r => r.url === '/tasks/j1/cancel')).toBe(true)
    expect(tasks.statusOf('n1')).toBe('cancelled')
    const gets = mock.history.get.length
    await vi.advanceTimersByTimeAsync(10000)
    expect(mock.history.get.length).toBe(gets)
  })

  it('stopAllPolling 清除所有计时器，reset 连状态一起清掉', async () => {
    const tasks = await import('../src/stores/tasks').then(m => m.useTasksStore())
    mock.onPost('/tasks').reply(() => envelope(started()))
    mock.onGet('/tasks/j1').reply(() => envelope(detail()))
    await tasks.start('n1', { pipeline: 'jsonl_window', mode: 'translate' })
    tasks.stopAllPolling()
    const before = mock.history.get.length
    await vi.advanceTimersByTimeAsync(10000)
    expect(mock.history.get.length).toBe(before)

    tasks.reset()
    expect(tasks.statusOf('n1')).toBeUndefined()
    expect(tasks.pipelineOf('n1')).toBeUndefined()
  })
})

describe('tasks store：恢复已有任务', () => {
  let mock: MockAdapter
  beforeEach(() => {
    setActivePinia(createPinia())
    mock = new MockAdapter(apiClient)
  })
  afterEach(() => { vi.clearAllTimers() })

  it('同一本书取最新的任务为权威状态：只轮询活跃的，译文的来源取最新那条翻译任务', async () => {
    const tasks = await import('../src/stores/tasks').then(m => m.useTasksStore())
    mock.onGet('/tasks/page').reply(() => envelope({
      page: 1, per_page: 100, total: 4,
      items: [
        item({ job_id: 'j4', novel_id: 'n1', status: 'done', mode: 'bootstrap', stage: '', pipeline_name: 'bootstrap_qa', created_at: 400 }),
        item({ job_id: 'j3', novel_id: 'n1', status: 'cancelled', mode: 'translate', pipeline_name: 'bootstrap_qa', created_at: 300 }),
        item({ job_id: 'j1', novel_id: 'n1', status: 'failed', mode: 'translate', pipeline_name: 'jsonl_window', created_at: 100 }),
        item({ job_id: 'j2', novel_id: 'n2', status: 'running', stage: 'translating', mode: 'translate', pipeline_name: 'jsonl_window', created_at: 200,
          progress: { unit: 'round', done: 1, total: 4 } }),
      ],
    }))
    mock.onGet('/tasks/j2').reply(() => envelope(detail({ job_id: 'j2', novel_id: 'n2' })))

    await tasks.bootstrap()

    expect(tasks.jobOf('n1')?.job_id).toBe('j4')
    expect(tasks.statusOf('n1')).toBe('done')
    expect(tasks.pipelineOf('n1')).toBe('bootstrap_qa', '动作任务不算，取最新那条翻译任务的流水线')

    await vi.advanceTimersByTimeAsync(3001)
    const urls = mock.history.get.map(h => h.url)
    expect(urls).toContain('/tasks/j2') // 活跃 → 启动轮询
    expect(urls.filter(u => u === '/tasks/page')).toHaveLength(1)
  })

  it('apply：只有翻译 / 重译任务更新 translatedBy，动作任务不动它', async () => {
    const tasks = await import('../src/stores/tasks').then(m => m.useTasksStore())
    tasks.apply(detail({ job_id: 'a', mode: 'translate', pipeline_name: 'jsonl_window' }))
    expect(tasks.pipelineOf('n1')).toBe('jsonl_window')
    tasks.apply(detail({ job_id: 'b', created_at: 200, mode: 'bootstrap', stage: '', pipeline_name: 'bootstrap_qa' }))
    expect(tasks.jobOf('n1')?.job_id).toBe('b')
    expect(tasks.pipelineOf('n1')).toBe('jsonl_window')
    tasks.apply(detail({ job_id: 'c', created_at: 300, mode: 'retranslate', pipeline_name: 'bootstrap_qa' }))
    expect(tasks.pipelineOf('n1')).toBe('bootstrap_qa')
  })

  it('创建时间相同（只精确到秒）时按 id 决定谁更新', async () => {
    const tasks = await import('../src/stores/tasks').then(m => m.useTasksStore())
    mock.onGet('/tasks/page').reply(() => envelope({
      page: 1, per_page: 100, total: 2,
      items: [
        item({ job_id: 'b', status: 'done', created_at: 500 }),
        item({ job_id: 'a', status: 'failed', created_at: 500 }),
      ],
    }))

    await tasks.bootstrap()

    expect(tasks.statusOf('n1')).toBe('done')
  })

  it('任务很多时翻页取全，迟到的旧任务轮询结果不会盖掉更新的任务', async () => {
    const tasks = await import('../src/stores/tasks').then(m => m.useTasksStore())
    mock.onPost('/tasks').reply(() => envelope(started()))
    await tasks.start('n1', { pipeline: 'jsonl_window', mode: 'translate' })
    const firstJob = tasks.jobOf('n1')!

    // 之后这本书又跑了一条更新的任务并已结束（比如在别的标签页里发起）
    const page = Array.from({ length: 100 }, (_, i) => item({ job_id: `pad-${i}`, novel_id: `pad-${i}`, status: 'done', created_at: 1 }))
    mock.onGet('/tasks/page').reply((config) => {
      const pageNumber = Number(config.params?.page)
      return pageNumber === 1
        ? envelope({ page: 1, per_page: 100, total: 101, items: page })
        : envelope({ page: 2, per_page: 100, total: 101, items: [
          item({ job_id: 'j9', novel_id: 'n1', status: 'done', created_at: nowSec() + 10 }),
        ]})
    })
    await tasks.bootstrap()
    expect(tasks.jobOf('n1')?.job_id).toBe('j9')

    // 旧任务的轮询结果此时才回来
    mock.onGet('/tasks/j1').reply(() => envelope(detail({ created_at: nowSec() })))
    await tasks.pollOnce('n1', 'j1')
    expect(tasks.jobOf('n1')?.job_id).toBe('j9', '旧任务的迟到结果被忽略')
    expect(tasks.statusOf('n1')).toBe('done')
    expect(firstJob.job_id).toBe('j1')
  })
})