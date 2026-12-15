import { describe, it, expect, afterEach } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'
import TasksPanel from '../src/components/TasksPanel.vue'
import type { TaskListItem } from '../src/types'
import { envelope } from './factories'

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

const ACTION = { key: 'bootstrap', label: '预分析', description: '只跑预分析（提取术语），不翻译' }

// glossary：任务用的那条流水线（jsonl_window）声明不声明术语表
async function mountPanel(failFromStart = false, opts: { glossary?: boolean; item?: Partial<TaskListItem> } = {}) {
  setActivePinia(createPinia())
  const mock = new MockAdapter(apiClient)
  let failing = failFromStart
  mock.onGet('/pipelines').reply(() => opts.glossary === undefined
    ? [500, { code: 50000, message: 'boom', data: null }]
    : envelope({ active: 'bootstrap_qa', items: [
      { name: 'jsonl_window', description: '切块并发直译', actions: [ACTION], capabilities: { glossary: opts.glossary, glossary_editable: true } },
    ] }))
  mock.onGet('/tasks/page').reply(() => failing
    ? [500, { code: 50000, message: 'boom', data: null }]
    : envelope({ page: 1, per_page: 100, total: 1, items: [item(opts.item)] }))
  wrapper = mount(TasksPanel, { props: { open: true } })
  await flushPromises()
  const refresh = async () => {
    ;(document.body.querySelector('.tasks-bar button') as HTMLButtonElement).click()
    await flushPromises()
  }
  return { failing: (value: boolean) => { failing = value }, refresh }
}
const jobButton = (text: string) =>
  [...document.body.querySelectorAll('.job-actions button')].find(b => b.textContent?.trim() === text)

const jobs = () => document.body.querySelectorAll('li.job').length
const hint = () => document.body.querySelector('.tasks-bar .hint')?.textContent ?? ''

describe('TasksPanel：术语表与动作标签', () => {
  it('任务的流水线有术语表：不管任务在不在跑都显示「术语表」，点击把书和流水线交给页面', async () => {
    await mountPanel(false, { glossary: true })
    expect(jobButton('术语表')).toBeTruthy()
    ;(jobButton('术语表') as HTMLButtonElement).click()
    await flushPromises()
    expect(wrapper!.emitted('glossary')).toEqual([['n1', 'jsonl_window']])

    wrapper!.unmount()
    document.body.innerHTML = ''
    await mountPanel(false, { glossary: true, item: { status: 'done' } })
    expect(jobButton('术语表')).toBeTruthy()
  })

  it('任务的流水线没有术语表：不显示「术语表」', async () => {
    await mountPanel(false, { glossary: false })
    expect(jobButton('术语表')).toBeUndefined()
    expect(jobButton('打开')).toBeTruthy()
  })

  it('动作（预分析）的标签取流水线声明的名字；拿不到流水线列表时显示动作键', async () => {
    await mountPanel(false, { glossary: true, item: { mode: 'bootstrap' } })
    const tags = () => [...document.body.querySelectorAll('.job-title .tag')].map(t => t.textContent?.trim())
    expect(tags()).toEqual(['预分析', '窗口直译（术语提取）'])

    wrapper!.unmount()
    document.body.innerHTML = ''
    await mountPanel(false, { item: { mode: 'bootstrap' } })
    expect(tags()).toEqual(['bootstrap', '窗口直译（术语提取）'])
  })
})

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
