import { describe, it, expect, afterEach } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'
import TasksPanel from '../src/components/TasksPanel.vue'
import type { TaskListItem } from '../src/types'

const envelope = (data: unknown) => [200, { code: 0, message: 'ok', data }] as const

const item = (over: Partial<TaskListItem> = {}): TaskListItem => ({
  job_id: 'j1', novel_id: 'n1', novel_title: '测试小说', status: 'translating', pipeline_name: 'jsonl_window',
  mode: 'translate', created_at: 100, updated_at: 100, progress: { unit: 'block', done: 5, total: 10 }, ...over,
})

let wrapper: VueWrapper | null = null
// 弹窗内容传送到 body 下，所以都从 document.body 里找
afterEach(() => {
  wrapper?.unmount()
  wrapper = null
  document.body.innerHTML = ''
})

async function mountPanel(failFromStart = false) {
  setActivePinia(createPinia())
  const mock = new MockAdapter(apiClient)
  let failing = failFromStart
  mock.onGet('/tasks/page').reply(() => failing
    ? [500, { code: 50000, message: 'boom', data: null }]
    : envelope({ page: 1, per_page: 100, total: 1, items: [item()] }))
  wrapper = mount(TasksPanel, { props: { open: true } })
  await flushPromises()
  const refresh = async () => {
    ;(document.body.querySelector('.tasks-bar button') as HTMLButtonElement).click()
    await flushPromises()
  }
  return { failing: (value: boolean) => { failing = value }, refresh }
}

const jobs = () => document.body.querySelectorAll('li.job').length
const hint = () => document.body.querySelector('.tasks-bar .hint')?.textContent ?? ''

describe('TasksPanel：加载失败时不丢掉已有的列表', () => {
  it('第一次就失败：显示失败提示', async () => {
    await mountPanel(true)
    expect(jobs()).toBe(0)
    expect(document.body.textContent).toContain('任务列表加载失败')
    expect(hint()).not.toContain('刷新失败')
  })

  it('列表已经显示后，一次刷新失败：列表留着，顶栏说明一下', async () => {
    const { failing, refresh } = await mountPanel()
    expect(jobs()).toBe(1)

    failing(true)
    await refresh()
    expect(jobs()).toBe(1)
    expect(document.body.textContent).not.toContain('任务列表加载失败')
    expect(hint()).toContain('刷新失败')

    // 下一次刷新成功，提示撤掉
    failing(false)
    await refresh()
    expect(jobs()).toBe(1)
    expect(hint()).not.toContain('刷新失败')
  })
})
