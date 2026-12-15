import { describe, it, expect, afterEach } from 'vitest'
import { h } from 'vue'
import { createPinia, setActivePinia } from 'pinia'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'
import BookCard from '../src/components/BookCard.vue'
import { useLlmStore } from '../src/stores/llm'
import { usePipelinesStore } from '../src/stores/pipelines'
import type { LlmProvider, LlmTestResult, NovelItem, PipelineInfo } from '../src/types'
import { envelope } from './factories'

const slot = (key: string, label: string) => ({ key, label, description: `${label}槽位` })
const provider: LlmProvider = {
  id: 'lp1', name: '我的豆包', kind: 'openai_chat', base_url: 'https://x/v1', api_key_masked: '1234',
  chat_path: '/chat/completions', headers: {}, timeout_seconds: 20, stream: false,
  default_model: 'm1', default_temperature: 0.3, models: { m1: {}, m2: {} },
  rate_limit_per_min: null, max_concurrency: null,
  model_options: ['m1', 'm2'], bindings: [], created_at: 0, updated_at: 0,
  enabled: true,
}
// withFlags=false 模拟旧后端：没有 slots / configured
function pipelines(configured: boolean, withFlags = true): PipelineInfo[] {
  return [{
    name: 'bootstrap_qa', description: '预分析后逐章精翻', actions: [{ key: 'bootstrap', label: '预分析', description: '只跑预分析' }],
    capabilities: { glossary: true, glossary_editable: false },
    ...(withFlags ? { slots: [slot('bootstrap', '预分析'), slot('translate', '翻译')], configured } : {}),
  }]
}

const novel: NovelItem = {
  id: 'n1', title: '测试小说', author: null, format: 'epub', cover_path: null, filesize_bytes: 0,
  folder_id: null, created_at: 0, chapter_total: 10, translations: [],
}

let wrapper: VueWrapper | null = null
afterEach(() => {
  wrapper?.unmount()
  wrapper = null
  document.body.innerHTML = ''
})

describe('llm store：provider 与装载', () => {
  it('load 同时拉 provider 和绑定；saveBindings 之后绑定和流水线状态一起刷新', async () => {
    setActivePinia(createPinia())
    const mock = new MockAdapter(apiClient)
    let pipelineCalls = 0
    let putBody: unknown = null
    mock.onGet('/llm/providers').reply(() => envelope({ items: [provider] }))
    mock.onGet('/llm/api-types').reply(() => envelope({ items: [
      { kind: 'openai_chat', enabled: true }, { kind: 'openai_responses', enabled: false }, { kind: 'anthropic', enabled: false },
    ] }))
    mock.onGet('/llm/bindings').reply(() => envelope({
      items: [{ pipeline_name: 'bootstrap_qa', slot: 'translate', provider_id: 'lp1', model: null }],
    }))
    // 第二次拉流水线时（装载保存后）变成已配置
    mock.onGet('/pipelines').reply(() => envelope({ active: 'bootstrap_qa', items: pipelines(++pipelineCalls > 1) }))
    mock.onPut('/llm/bindings/bootstrap_qa').reply((cfg) => {
      putBody = JSON.parse(cfg.data)
      return envelope({ items: [] })
    })

    const llm = useLlmStore()
    const pipes = usePipelinesStore()
    await pipes.load()
    expect(pipes.isConfigured('bootstrap_qa')).toBe(false)

    await llm.load()
    expect(llm.loaded).toBe(true)
    expect(llm.kindEnabled('openai_chat')).toBe(true)
    expect(llm.kindEnabled('anthropic')).toBe(false)
    expect(llm.providerById('lp1')?.model_options).toEqual(['m1', 'm2'])
    expect(llm.providerById('nope')).toBeUndefined()
    expect(llm.bindingOf('bootstrap_qa', 'bootstrap')).toBeNull()
    expect(llm.bindingOf('bootstrap_qa', 'translate')?.provider_id).toBe('lp1')

    await llm.saveBindings('bootstrap_qa', [{ slot: 'bootstrap', provider_id: 'lp1', model: 'm2' }])
    expect(putBody).toEqual({ items: [{ slot: 'bootstrap', provider_id: 'lp1', model: 'm2' }] })
    expect(pipelineCalls).toBe(2)
    expect(pipes.isConfigured('bootstrap_qa')).toBe(true)
  })

  it('测试连接：失败也是 200，原样返回 ok=false 和错误信息', async () => {
    setActivePinia(createPinia())
    const mock = new MockAdapter(apiClient)
    const result: LlmTestResult = { ok: false, model: 'm1', latency_ms: 12, error: 'connection refused' }
    mock.onPost('/llm/providers/lp1/test').reply(() => envelope(result))
    const llm = useLlmStore()
    expect(await llm.testProvider('lp1')).toEqual(result)
    expect(llm.testing.lp1).toBeFalsy()
  })

  it('旧后端没有 configured 字段：按已配置处理', async () => {
    setActivePinia(createPinia())
    const mock = new MockAdapter(apiClient)
    mock.onGet('/pipelines').reply(() => envelope({ active: 'bootstrap_qa', items: pipelines(false, false) }))
    const pipes = usePipelinesStore()
    await pipes.load()
    expect(pipes.isConfigured('bootstrap_qa')).toBe(true)
  })
})

async function mountCard(items: PipelineInfo[]) {
  const pinia = createPinia()
  setActivePinia(pinia)
  const mock = new MockAdapter(apiClient)
  mock.onGet('/pipelines').reply(() => envelope({ active: 'bootstrap_qa', items }))
  const pipes = usePipelinesStore()
  await pipes.load()
  // 书卡里有去设置页的 router-link；测试里不装路由，用一个最小替身
  const RouterLink = { props: ['to'], setup: (p: { to: string }, { slots }: any) => () => h('a', { href: p.to }, slots.default?.()) }
  wrapper = mount(BookCard, { props: { novel }, global: { plugins: [pinia], stubs: { RouterLink } } })
  await flushPromises()
  const button = (text: string) => wrapper!.findAll('button').find(b => b.text().trim() === text)
  return { wrapper, mock, button }
}

describe('BookCard：流水线没装载 LLM 时拦住任务', () => {
  it('configured=false：发起任务的按钮都禁用，并给出设置页链接', async () => {
    const { wrapper, button } = await mountCard(pipelines(false))
    expect(button('开始翻译')!.attributes('disabled')).toBeDefined()
    expect(button('预分析')!.attributes('disabled')).toBeDefined()
    // 阅读 / 删除 / 术语表不受影响
    expect(button('删除')!.attributes('disabled')).toBeUndefined()
    const link = wrapper.find('a[href="/settings"]')
    expect(link.exists()).toBe(true)
    expect(link.text()).toBe('未装载 LLM，去设置')
  })

  it('configured=true：正常发起', async () => {
    const { mock, button } = await mountCard(pipelines(true))
    expect(button('开始翻译')!.attributes('disabled')).toBeUndefined()
    expect(button('预分析')!.attributes('disabled')).toBeUndefined()
    await button('开始翻译')!.trigger('click')
    await flushPromises()
    expect(mock.history.post).toHaveLength(1)
  })

  it('旧后端（没有 configured 字段）：不拦', async () => {
    const { button } = await mountCard(pipelines(false, false))
    expect(button('开始翻译')!.attributes('disabled')).toBeUndefined()
  })
})
