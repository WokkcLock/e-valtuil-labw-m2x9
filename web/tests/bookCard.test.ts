import { describe, it, expect, afterEach, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'
import BookCard from '../src/components/BookCard.vue'
import { usePipelinesStore } from '../src/stores/pipelines'
import { useTasksStore, type JobState } from '../src/stores/tasks'
import type { NovelItem, PipelineChapterSummary, PipelineInfo } from '../src/types'
import { envelope, job, started } from './factories'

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

const ACTION = { key: 'bootstrap', label: '预分析', description: '只跑预分析（提取术语），不翻译' }
const PIPELINES: PipelineInfo[] = [
  { name: 'bootstrap_qa', description: '预分析后逐章精翻', actions: [ACTION], capabilities: { glossary: true, glossary_editable: false } },
  { name: 'jsonl_window', description: '切块并发直译', actions: [ACTION], capabilities: { glossary: true, glossary_editable: true } },
]

// 某条流水线在这本书上的翻译概况
const translated = (pipeline_name: string, chapter_translated: number, total = 10): PipelineChapterSummary =>
  ({ pipeline_name, chapter_total: total, chapter_translated, chapter_pending: total - chapter_translated })

function novel(over: Partial<NovelItem> = {}): NovelItem {
  return {
    id: 'n1', title: '测试小说', author: null, format: 'epub', cover_path: null, filesize_bytes: 0,
    folder_id: null, created_at: 0, chapter_total: 10, translations: [], ...over
  }
}

let wrapper: VueWrapper | null = null
afterEach(() => {
  wrapper?.unmount()
  wrapper = null
  document.body.innerHTML = ''
})

async function mountCard(
  n: NovelItem,
  opts: { job?: JobState; pipelines?: PipelineInfo[] | 'unavailable'; choice?: string } = {},
) {
  const pinia = createPinia()
  setActivePinia(pinia)
  localStorage.clear()
  // 上次开始任务时用的流水线（localStorage 里记着的）
  if (opts.choice) localStorage.setItem('elab.pipeline', opts.choice)
  const mock = new MockAdapter(apiClient)
  mock.onGet('/pipelines').reply(() => opts.pipelines === 'unavailable'
    ? [500, { code: 50000, message: 'boom', data: null }]
    : envelope({ active: 'bootstrap_qa', items: opts.pipelines ?? PIPELINES }))
  const pipelines = usePipelinesStore()
  await pipelines.load()
  const tasks = useTasksStore()
  if (opts.job) tasks.byNovel.set('n1', opts.job)
  wrapper = mount(BookCard, {
    props: { novel: n },
    global: { plugins: [pinia], stubs: { RouterLink: { props: ['to'], template: '<a :href="to"><slot /></a>' } } },
  })
  await flushPromises()
  const button = (text: string) => wrapper!.findAll('button').find(b => b.text().trim() === text)
  const bodyOfLastPost = () => JSON.parse(mock.history.post[mock.history.post.length - 1].data)
  return { wrapper, mock, tasks, pipelines, button, bodyOfLastPost }
}

const confirmButton = (text: string) =>
  [...document.body.querySelectorAll('.modal-foot button')].find(b => b.textContent?.trim() === text)

describe('BookCard：流水线声明的动作', () => {
  it('没有译文也有「阅读」（次要样式），点封面同样打开：未译章节在阅读器里显示原文', async () => {
    const { wrapper, button } = await mountCard(novel())
    const read = button('阅读')!
    expect(read).toBeTruthy()
    expect(read.classes()).toContain('btn-ghost')
    expect(read.attributes('title')).toBe('还没有译文，先读原文')
    await read.trigger('click')
    await wrapper.find('.cover').trigger('click')
    expect(wrapper.emitted('open')).toEqual([['n1'], ['n1']])
  })
  it('未翻译的书：选择器默认是服务端的默认流水线，「开始翻译」带上它', async () => {
    const { wrapper, mock, button, bodyOfLastPost } = await mountCard(novel())

    expect(wrapper.find('.badge').text()).toBe('未翻译')
    expect(wrapper.findAll('select option').map(o => o.text())).toEqual(['精翻（预分析 + QA）', '窗口直译（术语提取）'])
    expect(wrapper.find('select').element.value).toBe('bootstrap_qa')
    expect(button('预分析')).toBeTruthy()
    expect(button('开始翻译')).toBeTruthy()
    expect(button('术语表')).toBeTruthy()
    expect(button('重译')).toBeUndefined()

    mock.onPost('/tasks').reply(() => envelope(started()))
    await button('开始翻译')!.trigger('click')
    await flushPromises()
    expect(bodyOfLastPost()).toEqual({ novel_id: 'n1', pipeline_name: 'bootstrap_qa', mode: 'translate' })
    // 提交后这本书有了进行中的任务
    expect(wrapper.find('.badge').text()).toBe('排队中')
    expect(button('取消任务')).toBeTruthy()
    expect(button('开始翻译')).toBeUndefined()
  })

  it('渲染流水线声明的动作按钮，点击以动作键作为 mode 发起任务', async () => {
    const { wrapper, mock, button, bodyOfLastPost } = await mountCard(novel())
    expect(button('预分析')!.attributes('title')).toBe(ACTION.description)
    mock.onPost('/tasks').reply(() => envelope(started({ mode: 'bootstrap' })))

    await button('预分析')!.trigger('click')
    await flushPromises()

    expect(bodyOfLastPost()).toEqual({ novel_id: 'n1', pipeline_name: 'bootstrap_qa', mode: 'bootstrap' })
    expect(wrapper.find('.badge').text()).toBe('排队中')
  })

  it('动作按钮在未装载或忙时禁用', async () => {
    const unconfigured = PIPELINES.map(p => ({ ...p, configured: false }))
    const { wrapper, button } = await mountCard(novel(), { pipelines: unconfigured })

    expect(button('预分析')!.attributes('disabled')).toBeDefined()
    expect(button('开始翻译')!.attributes('disabled')).toBeDefined()
    expect(wrapper.find('a.warn').text()).toBe('未装载 LLM，去设置')
    expect(wrapper.text()).not.toContain('流水线列表加载失败')

    // 提交请求一直没返回：按钮保持禁用，挡住连点
    const { mock: busyMock, button: busyButton } = await mountCard(novel())
    busyMock.onPost('/tasks').reply(() => new Promise(() => {}))

    await busyButton('预分析')!.trigger('click')
    await flushPromises()
    expect(busyButton('预分析')!.attributes('disabled')).toBeDefined()
  })

  it('动作列表为空时不渲染动作按钮', async () => {
    const { wrapper, button } = await mountCard(novel(), {
      pipelines: [{ name: 'bootstrap_qa', description: '预分析后逐章精翻', actions: [], capabilities: { glossary: true, glossary_editable: false } }],
    })
    expect(button('预分析')).toBeUndefined()
    // 「阅读」不是流水线动作，永远在
    expect(wrapper.findAll('.actions:not(.minor) button').map(b => b.text())).toEqual(['开始翻译', '阅读'])
  })

  it('只有 capabilities.glossary 为真才显示「术语表」', async () => {
    const withGlossary = await mountCard(novel())
    await withGlossary.button('术语表')!.trigger('click')
    expect(withGlossary.wrapper.emitted('glossary')).toEqual([['n1', 'bootstrap_qa']])

    const without = await mountCard(novel(), {
      pipelines: [{ name: 'bootstrap_qa', description: '预分析后逐章精翻', actions: [ACTION], capabilities: { glossary: false, glossary_editable: false } }],
    })
    expect(without.button('术语表')).toBeUndefined()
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
    await button('预分析')!.trigger('click')
    await flushPromises()
    expect(bodyOfLastPost()).toEqual({ novel_id: 'n1', pipeline_name: 'jsonl_window', mode: 'bootstrap' })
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

  it('拿不到流水线列表：不显示选择器和动作按钮，提示去设置', async () => {
    const { wrapper, button } = await mountCard(novel(), { pipelines: 'unavailable' })

    expect(wrapper.find('select').exists()).toBe(false)
    expect(button('预分析')).toBeUndefined()
    expect(button('术语表')).toBeUndefined()
    // 不知道该发给哪条流水线：不能发起任务
    expect(button('开始翻译')!.attributes('disabled')).toBeDefined()
    expect(wrapper.find('.minor .warn').text()).toBe('流水线列表加载失败，刷新重试')
  })

  it('「删除」把书 id 交给页面', async () => {
    const { wrapper, button } = await mountCard(novel())
    await button('删除')!.trigger('click')
    expect(wrapper.emitted('remove')).toEqual([['n1']])
  })
})

describe('BookCard：重译', () => {
  it('已译完、所选流水线就是译文的出处：只有「阅读」和「重译」；点阅读把书 id 交给页面', async () => {
    const { wrapper, button } = await mountCard(novel({ translations: [translated('bootstrap_qa', 10)] }))

    expect(wrapper.find('.badge').text()).toBe('已译完')
    expect(wrapper.find('select').element.value).toBe('bootstrap_qa')
    expect(button('开始翻译')).toBeUndefined()
    expect(button('继续翻译')).toBeUndefined()
    expect(button('重译')).toBeTruthy()
    await button('阅读')!.trigger('click')
    expect(wrapper.emitted('open')).toEqual([['n1']])
  })

  it('所选流水线已有译文时显示「重译」，确认后以 mode=retranslate 发起', async () => {
    const { mock, button, bodyOfLastPost } = await mountCard(novel({ translations: [translated('bootstrap_qa', 10)] }))

    await button('重译')!.trigger('click')
    await flushPromises()
    const dialog = document.body.querySelector('.modal')!.textContent ?? ''
    expect(dialog).toContain('重新翻译')
    expect(dialog).toContain('将清空「精翻（预分析 + QA）」在《测试小说》上的 10 章译文并整本重译；已提取的术语与预分析结果会保留。')
    expect(mock.history.post.length).toBe(0)

    mock.onPost('/tasks').reply(() => envelope(started({ mode: 'retranslate' })))
    confirmButton('清空并重译')!.click()
    await flushPromises()
    expect(bodyOfLastPost()).toEqual({ novel_id: 'n1', pipeline_name: 'bootstrap_qa', mode: 'retranslate' })
    expect(document.body.querySelector('.modal')).toBeNull()
  })

  it('确认框里选「先不要」什么都不发', async () => {
    const { mock, button } = await mountCard(novel({ translations: [translated('bootstrap_qa', 10)] }))
    await button('重译')!.trigger('click')
    await flushPromises()

    confirmButton('先不要')!.click()
    await flushPromises()
    expect(mock.history.post.length).toBe(0)
    expect(document.body.querySelector('.modal')).toBeNull()
  })

  it('所选流水线还没有译文（译文是别的流水线出的）：不显示「重译」，标出现有译文的出处', async () => {
    const { wrapper, button } = await mountCard(
      novel({ translations: [translated('jsonl_window', 10)] }))

    expect(wrapper.find('select').element.value).toBe('jsonl_window')
    await wrapper.find('select').setValue('bootstrap_qa')

    expect(wrapper.find('.badge').text()).toBe('未翻译')
    expect(wrapper.find('.src').text()).toBe('直译')
    expect(button('重译')).toBeUndefined()
    expect(button('开始翻译')).toBeTruthy()
  })

  it('译了一部分、流水线没换：「继续翻译」和「重译」都在', async () => {
    const { wrapper, button } = await mountCard(novel({ translations: [translated('bootstrap_qa', 4)] }))

    expect(wrapper.find('.badge').text()).toBe('已译 4 / 10 章')
    expect(wrapper.find('.prog > div').attributes('style')).toContain('width: 40%')
    expect(button('继续翻译')).toBeTruthy()
    expect(button('重译')).toBeTruthy()
  })

  it('重译被取消、一章译文都没有：徽标按所选流水线的译文算，不跟着那条没产出译文的任务', async () => {
    const { wrapper, button } = await mountCard(novel(), {
      choice: 'jsonl_window',
      job: job({ status: 'cancelled', mode: 'retranslate', pipeline_name: 'bootstrap_qa', progress: { unit: 'block', done: 0, total: 0 } }),
    })

    expect(wrapper.find('select').element.value).toBe('jsonl_window')
    expect(wrapper.find('.badge').text()).toBe('未翻译')
    expect(wrapper.find('.src').exists()).toBe(false)
    expect(button('开始翻译')).toBeTruthy()
  })
})

describe('BookCard：进行中的任务', () => {
  it('显示进度、只能取消；取消后回到可发起状态', async () => {
    const { wrapper, mock, button } = await mountCard(novel(), { job: job({ pipeline_name: 'bootstrap_qa' }) })

    expect(wrapper.find('.badge').text()).toBe('翻译中 50%')
    expect(wrapper.find('.job-line').text()).toBe('翻译 · 精翻（预分析 + QA） · 5 / 10 块')
    expect(wrapper.find('.prog > div').attributes('style')).toContain('width: 50%')
    expect((wrapper.find('select').element as HTMLSelectElement).disabled).toBe(true)
    expect(button('预分析')).toBeUndefined()
    expect(button('重译')).toBeUndefined()
    expect(button('开始翻译')).toBeUndefined()

    mock.onPost('/tasks/j1/cancel').reply(() => envelope(null))
    await button('取消任务')!.trigger('click')
    await flushPromises()
    expect(mock.history.post[0].url).toBe('/tasks/j1/cancel')
    expect(wrapper.find('.badge').text()).toBe('已取消 · 0 / 10 章')
    expect(button('开始翻译')).toBeTruthy()
  })

  it('其他流水线的任务进行中时徽标显示该流水线且不显示进度条', async () => {
    const { wrapper, button } = await mountCard(
      novel({ translations: [translated('bootstrap_qa', 4)] }), { job: job() })

    expect(wrapper.find('select').element.value).toBe('bootstrap_qa')
    expect(wrapper.find('.badge').text()).toBe('直译任务进行中')
    expect(wrapper.find('.prog').exists()).toBe(false)
    expect(button('取消任务')).toBeTruthy()
    // 这条流水线已有的 4 章仍然可读
    await button('阅读')!.trigger('click')
    expect(wrapper.emitted('open')).toEqual([['n1']])
  })

  // 徽标的百分比由 useTranslationStatus 的 badgeFor 统一算；任务行在预分析阶段只认按轮的进度
  it('动作任务（预分析）：任务行按轮显示', async () => {
    const { wrapper } = await mountCard(novel(), {
      job: job({ pipeline_name: 'bootstrap_qa', mode: 'bootstrap', stage: 'bootstrap', progress: { unit: 'round', done: 2, total: 4 } }),
    })
    expect(wrapper.find('.badge').text()).toBe('预分析中 50%')
    expect(wrapper.find('.job-line').text()).toBe('预分析 · 精翻（预分析 + QA） · 第 2 / 4 轮')
  })

  it('预分析阶段不拿翻译的块数当进度；流水线没上报进度时也不显示 0 / 0', async () => {
    const { wrapper, tasks } = await mountCard(novel(), {
      job: job({ pipeline_name: 'bootstrap_qa', mode: 'bootstrap', stage: 'bootstrap', progress: { unit: 'block', done: 0, total: 172 } }),
    })
    expect(wrapper.find('.badge').text()).toBe('预分析中 0%')
    expect(wrapper.find('.job-line').text()).toBe('预分析 · 精翻（预分析 + QA）')

    tasks.byNovel.set('n1', job({ pipeline_name: 'bootstrap_qa', progress: { unit: 'block', done: 0, total: 0 } }))
    await flushPromises()
    expect(wrapper.find('.job-line').text()).toBe('翻译 · 精翻（预分析 + QA）')
    expect(wrapper.find('.badge').text()).toBe('翻译中')
  })

  it('翻译中也能读已经译出来的章节', async () => {
    const { wrapper, button } = await mountCard(
      novel({ translations: [translated('bootstrap_qa', 3)] }), { job: job({ pipeline_name: 'bootstrap_qa' }) })
    expect(button('阅读')).toBeTruthy()
    await button('阅读')!.trigger('click')
    expect(wrapper.emitted('open')).toEqual([['n1']])
  })
})
