import { describe, it, expect, afterEach, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'
import BookCard from '../src/components/BookCard.vue'
import { usePipelinesStore } from '../src/stores/pipelines'
import { useTasksStore, type JobState } from '../src/stores/tasks'
import type { NovelItem, PipelineInfo, StartTaskResult } from '../src/types'

const envelope = (data: unknown) => [200, { code: 0, message: 'ok', data }] as const

// 新版 Node 自带一个全局 localStorage（没给 --localstorage-file 时取出来是 undefined），
// vitest 的 jsdom 环境不覆盖已存在的全局，所以这里自己放一个内存版
const storage = new Map<string, string>()
vi.stubGlobal('localStorage', {
  getItem: (key: string) => storage.get(key) ?? null,
  setItem: (key: string, value: string) => { storage.set(key, String(value)) },
  removeItem: (key: string) => { storage.delete(key) },
  clear: () => storage.clear(),
} as Storage)
afterEach(() => storage.clear())

const PIPELINES: PipelineInfo[] = [
  { name: 'bootstrap_qa', description: '预分析后逐章精翻', supports_analysis: true },
  { name: 'jsonl_window', description: '切块并发直译', supports_analysis: true },
]

function novel(over: Partial<NovelItem> = {}): NovelItem {
  return {
    id: 'n1', title: '测试小说', author: null, format: 'epub', cover_path: null, filesize_bytes: 0,
    folder_id: null, created_at: 0, chapter_total: 10, chapter_translated: 0, chapter_pending: 10, ...over,
  }
}

function job(over: Partial<JobState> = {}): JobState {
  return {
    job_id: 'j1', novel_id: 'n1', status: 'translating', pipeline_name: 'jsonl_window', mode: 'translate',
    created_at: 0, updated_at: 0, progress: { unit: 'block', done: 5, total: 10 }, ...over,
  }
}

const started = (over: Partial<StartTaskResult> = {}): StartTaskResult => ({
  job_id: 'j1', status: 'queued', pipeline_name: 'bootstrap_qa', mode: 'translate', reused: false, ...over,
})

let wrapper: VueWrapper | null = null
afterEach(() => {
  wrapper?.unmount()
  wrapper = null
  document.body.innerHTML = ''
})

async function mountCard(
  n: NovelItem,
  opts: {
    translatedBy?: string; job?: JobState; pipelines?: PipelineInfo[] | 'unavailable'
    // 上次开始任务时用的流水线（localStorage 里记着的）
    choice?: string
  } = {},
) {
  const pinia = createPinia()
  setActivePinia(pinia)
  localStorage.clear()
  if (opts.choice) localStorage.setItem('elab.pipeline', opts.choice)
  const mock = new MockAdapter(apiClient)
  mock.onGet('/pipelines').reply(() => opts.pipelines === 'unavailable'
    ? [500, { code: 50000, message: 'boom', data: null }]
    : envelope({ active: 'bootstrap_qa', items: opts.pipelines ?? PIPELINES }))
  const pipelines = usePipelinesStore()
  await pipelines.load()
  const tasks = useTasksStore()
  if (opts.translatedBy) tasks.translatedBy.set('n1', opts.translatedBy)
  if (opts.job) tasks.byNovel.set('n1', opts.job)
  wrapper = mount(BookCard, { props: { novel: n }, global: { plugins: [pinia] } })
  await flushPromises()
  const button = (text: string) => wrapper!.findAll('button').find(b => b.text().trim() === text)
  const bodyOfLastPost = () => JSON.parse(mock.history.post[mock.history.post.length - 1].data)
  return { wrapper, mock, tasks, pipelines, button, bodyOfLastPost }
}

const confirmButton = (text: string) =>
  [...document.body.querySelectorAll('.modal-foot button')].find(b => b.textContent?.trim() === text)

describe('BookCard：流水线选择与发起任务', () => {
  it('未翻译的书：选择器默认是服务端的默认流水线，「开始翻译」带上它', async () => {
    const { wrapper, mock, button, bodyOfLastPost } = await mountCard(novel())

    expect(wrapper.find('.badge').text()).toBe('未翻译')
    expect(wrapper.findAll('select option').map(o => o.text())).toEqual(['精翻（预分析 + QA）', '窗口直译（术语提取）'])
    expect(wrapper.find('select').element.value).toBe('bootstrap_qa')
    expect(button('训练')).toBeTruthy()
    expect(button('开始翻译')).toBeTruthy()
    expect(button('术语表')).toBeTruthy()

    mock.onPost('/tasks').reply(() => envelope(started()))
    await button('开始翻译')!.trigger('click')
    await flushPromises()
    expect(bodyOfLastPost()).toEqual({ novel_id: 'n1', pipeline_name: 'bootstrap_qa', mode: 'translate' })
    // 提交后这本书有了进行中的任务
    expect(wrapper.find('.badge').text()).toBe('排队中')
    expect(button('取消任务')).toBeTruthy()
    expect(button('开始翻译')).toBeUndefined()
  })

  it('「训练」只做预分析：mode = analyze', async () => {
    const { mock, button, bodyOfLastPost } = await mountCard(novel())
    mock.onPost('/tasks').reply(() => envelope(started({ mode: 'analyze' })))

    await button('训练')!.trigger('click')
    await flushPromises()

    expect(bodyOfLastPost()).toEqual({ novel_id: 'n1', pipeline_name: 'bootstrap_qa', mode: 'analyze' })
  })

  it('在这张卡上换流水线：请求用新流水线；开始任务后才把它记成「上次用的」', async () => {
    const { wrapper, mock, button, bodyOfLastPost, pipelines } = await mountCard(novel())
    await wrapper.find('select').setValue('jsonl_window')

    expect(pipelines.selected('n1')).toBe('jsonl_window')
    // 只是选了一下，还没用：只是这本书的选择，不改动别的书
    expect(localStorage.getItem('elab.pipeline')).toBeNull()
    expect(pipelines.selected('n2')).toBe('bootstrap_qa')

    mock.onPost('/tasks').reply(() => envelope(started({ pipeline_name: 'jsonl_window' })))
    await button('开始翻译')!.trigger('click')
    await flushPromises()
    expect(bodyOfLastPost()).toEqual({ novel_id: 'n1', pipeline_name: 'jsonl_window', mode: 'translate' })
    // 真的用它开始了任务：以后新上传的书默认也用它
    expect(localStorage.getItem('elab.pipeline')).toBe('jsonl_window')
    expect(pipelines.selected('n2')).toBe('jsonl_window')
  })

  it('新上传的书默认用上次开始任务时的流水线', async () => {
    const { wrapper, button, bodyOfLastPost, mock } = await mountCard(novel(), { choice: 'jsonl_window' })
    expect(wrapper.find('select').element.value).toBe('jsonl_window')
    mock.onPost('/tasks').reply(() => envelope(started({ pipeline_name: 'jsonl_window' })))
    await button('训练')!.trigger('click')
    await flushPromises()
    expect(bodyOfLastPost()).toEqual({ novel_id: 'n1', pipeline_name: 'jsonl_window', mode: 'analyze' })
  })

  it('记着的流水线已经不存在（换了后端）：回到服务端默认', async () => {
    const { wrapper } = await mountCard(novel(), { choice: 'gone_pipe' })
    expect(wrapper.find('select').element.value).toBe('bootstrap_qa')
  })

  it('「术语表」看的是这张卡上选中的那条流水线', async () => {
    const { wrapper, button } = await mountCard(novel())
    await button('术语表')!.trigger('click')
    await wrapper.find('select').setValue('jsonl_window')
    await button('术语表')!.trigger('click')
    expect(wrapper.emitted('glossary')).toEqual([['n1', 'bootstrap_qa'], ['n1', 'jsonl_window']])
  })

  it('流水线没有预分析阶段时不显示「训练」和「术语表」', async () => {
    const { button } = await mountCard(novel(), {
      pipelines: [{ name: 'plain', description: '只翻译', supports_analysis: false }],
    })
    expect(button('训练')).toBeUndefined()
    expect(button('术语表')).toBeUndefined()
    expect(button('开始翻译')).toBeTruthy()
  })

  it('拿不到流水线列表（旧后端）：不显示选择器，请求里也不带流水线', async () => {
    const { wrapper, mock, button, bodyOfLastPost } = await mountCard(novel(), { pipelines: 'unavailable' })

    expect(wrapper.find('select').exists()).toBe(false)
    expect(button('训练')).toBeUndefined()
    mock.onPost('/tasks').reply(() => envelope(started()))
    await button('开始翻译')!.trigger('click')
    await flushPromises()
    expect(bodyOfLastPost()).toEqual({ novel_id: 'n1', mode: 'translate' })
  })
})

describe('BookCard：切换流水线与重译确认', () => {
  it('已译完、流水线没换：只有「阅读」；点阅读把书 id 交给页面', async () => {
    const { wrapper, button } = await mountCard(
      novel({ chapter_translated: 10, chapter_pending: 0 }), { translatedBy: 'bootstrap_qa' })

    expect(wrapper.find('.badge').text()).toBe('已译完')
    expect(wrapper.find('.src').text()).toBe('精翻（预分析 + QA）')
    expect(wrapper.find('.btn-danger').exists()).toBe(false)
    await button('阅读')!.trigger('click')
    expect(wrapper.emitted('open')).toEqual([['n1']])
  })

  it('上次用的是另一条流水线：已有译文的书还是默认跟着现有译文，不逼人重译', async () => {
    const { wrapper, button } = await mountCard(
      novel({ chapter_translated: 10, chapter_pending: 0 }), { translatedBy: 'bootstrap_qa', choice: 'jsonl_window' })

    expect(wrapper.find('select').element.value).toBe('bootstrap_qa')
    expect(button('阅读')).toBeTruthy()
    expect(wrapper.find('.btn-danger').exists()).toBe(false)
  })

  it('重译被取消、一章译文都没有：不显示译文来源，流水线也不跟着那条没产出译文的任务', async () => {
    const { wrapper, button } = await mountCard(novel(), {
      translatedBy: 'bootstrap_qa', choice: 'jsonl_window',
      job: job({ status: 'cancelled', mode: 'retranslate', pipeline_name: 'bootstrap_qa' }),
    })

    expect(wrapper.find('.badge').text()).toBe('已取消 · 0 / 10 章')
    expect(wrapper.find('.src').exists()).toBe(false)
    expect(wrapper.find('select').element.value).toBe('jsonl_window')
    expect(button('开始翻译')).toBeTruthy()
  })

  it('已译完、换了流水线：主按钮变成重译，现有译文仍可阅读；确认后才发 retranslate', async () => {
    const { wrapper, mock, button } = await mountCard(
      novel({ chapter_translated: 10, chapter_pending: 0 }), { translatedBy: 'bootstrap_qa' })

    await wrapper.find('select').setValue('jsonl_window')
    expect(wrapper.find('.btn-danger').text()).toBe('用「直译」重译')
    expect(button('阅读')).toBeTruthy()
    expect(button('只续译剩余章节')).toBeUndefined()

    await wrapper.find('.btn-danger').trigger('click')
    await flushPromises()
    const dialog = document.body.querySelector('.modal')!.textContent ?? ''
    expect(dialog).toContain('窗口直译（术语提取）')
    expect(dialog).toContain('测试小说')
    expect(dialog).toContain('现有的 10 章译文会被清空')
    expect(mock.history.post.length).toBe(0)

    mock.onPost('/tasks').reply(() => envelope(started({ mode: 'retranslate', pipeline_name: 'jsonl_window' })))
    confirmButton('清空并重译')!.click()
    await flushPromises()
    expect(JSON.parse(mock.history.post[0].data)).toEqual({ novel_id: 'n1', pipeline_name: 'jsonl_window', mode: 'retranslate' })
    expect(document.body.querySelector('.modal')).toBeNull()
  })

  it('确认框里选「先不要」什么都不发', async () => {
    const { wrapper, mock } = await mountCard(
      novel({ chapter_translated: 10, chapter_pending: 0 }), { translatedBy: 'bootstrap_qa' })
    await wrapper.find('select').setValue('jsonl_window')
    await wrapper.find('.btn-danger').trigger('click')
    await flushPromises()

    confirmButton('先不要')!.click()
    await flushPromises()
    expect(mock.history.post.length).toBe(0)
    expect(document.body.querySelector('.modal')).toBeNull()
  })

  it('译了一部分、换了流水线：可以整本重译，也可以只续译剩余章节', async () => {
    const { wrapper, mock, button, bodyOfLastPost } = await mountCard(
      novel({ chapter_translated: 4, chapter_pending: 6 }), { translatedBy: 'bootstrap_qa' })

    expect(wrapper.find('.badge').text()).toBe('已译 4 / 10 章')
    await wrapper.find('select').setValue('jsonl_window')
    expect(wrapper.find('.btn-danger').text()).toBe('换「直译」重译')

    mock.onPost('/tasks').reply(() => envelope(started()))
    await button('只续译剩余章节')!.trigger('click')
    await flushPromises()
    expect(bodyOfLastPost()).toEqual({ novel_id: 'n1', pipeline_name: 'jsonl_window', mode: 'translate' })
  })

  it('译了一部分、流水线没换：直接「继续翻译」', async () => {
    const { button } = await mountCard(
      novel({ chapter_translated: 4, chapter_pending: 6 }), { translatedBy: 'bootstrap_qa' })
    expect(button('继续翻译')).toBeTruthy()
    expect(button('只续译剩余章节')).toBeUndefined()
    expect(button('阅读')).toBeUndefined()
  })
})

describe('BookCard：进行中的任务', () => {
  it('显示进度、只能取消；取消后回到可发起状态', async () => {
    const { wrapper, mock, button } = await mountCard(novel(), { job: job() })

    expect(wrapper.find('.badge').text()).toBe('翻译中 50%')
    expect(wrapper.find('.job-line').text()).toBe('翻译 · 窗口直译（术语提取） · 5 / 10 块')
    expect(wrapper.find('.prog > div').attributes('style')).toContain('width: 50%')
    expect((wrapper.find('select').element as HTMLSelectElement).disabled).toBe(true)
    expect(button('训练')).toBeUndefined()
    expect(button('开始翻译')).toBeUndefined()

    mock.onPost('/tasks/j1/cancel').reply(() => envelope(null))
    await button('取消任务')!.trigger('click')
    await flushPromises()
    expect(mock.history.post[0].url).toBe('/tasks/j1/cancel')
    expect(wrapper.find('.badge').text()).toBe('已取消 · 0 / 10 章')
    expect(button('开始翻译')).toBeTruthy()
  })

  it('训练任务：进度按轮显示', async () => {
    const { wrapper } = await mountCard(novel(), {
      job: job({ mode: 'analyze', status: 'bootstrap', progress: { unit: 'round', done: 2, total: 4 } }),
    })
    expect(wrapper.find('.badge').text()).toBe('训练中 · 第 2 / 4 轮')
  })

  it('预分析阶段不拿翻译的块数当进度；流水线没上报进度时也不显示 0 / 0', async () => {
    const { wrapper, tasks } = await mountCard(novel(), {
      job: job({ mode: 'analyze', status: 'bootstrap', progress: { unit: 'block', done: 0, total: 172 } }),
    })
    expect(wrapper.find('.badge').text()).toBe('训练中')
    expect(wrapper.find('.job-line').text()).toBe('训练 · 窗口直译（术语提取）')

    tasks.byNovel.set('n1', job({ pipeline_name: 'bootstrap_qa', progress: { unit: 'block', done: 0, total: 0 } }))
    await flushPromises()
    expect(wrapper.find('.job-line').text()).toBe('翻译 · 精翻（预分析 + QA）')
    expect(wrapper.find('.badge').text()).toBe('翻译中')
  })

  it('翻译中也能读已经译出来的章节', async () => {
    const { wrapper, button } = await mountCard(novel({ chapter_translated: 3, chapter_pending: 7 }), { job: job() })
    expect(button('阅读')).toBeTruthy()
    await button('阅读')!.trigger('click')
    expect(wrapper.emitted('open')).toEqual([['n1']])
  })

  it('任务进行中不显示「译文来源」：它此时指向正在跑的流水线，不是现有译文的出处', async () => {
    const { wrapper, tasks } = await mountCard(
      novel({ chapter_translated: 4, chapter_pending: 6 }), { translatedBy: 'bootstrap_qa', job: job() })

    // job() 用的是 jsonl_window：现有 4 章是精翻的，正在用窗口直译续译
    expect(wrapper.find('.src').exists()).toBe(false)

    tasks.byNovel.set('n1', job({ status: 'cancelled' }))
    await flushPromises()
    expect(wrapper.find('.src').text()).toBe('精翻（预分析 + QA）')
  })
})
