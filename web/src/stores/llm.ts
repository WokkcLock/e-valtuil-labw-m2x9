import { defineStore } from 'pinia'
import { ref } from 'vue'
import { llmApi } from '../api/llm'
import { usePipelinesStore } from './pipelines'
import type { LlmApiType, LlmBinding, LlmBindingInput, LlmProvider, LlmProviderBody, LlmProviderKind, LlmTestResult } from '../types'

export const useLlmStore = defineStore('llm', () => {
  const providers = ref<LlmProvider[]>([])
  const bindings = ref<LlmBinding[]>([])
  // 后端 [llm.api_types] 开关；旧后端没有这个接口时为空 = 不在前端拦，交给服务端报错
  const apiTypes = ref<LlmApiType[]>([])
  const loaded = ref(false)
  // 正在测试连接的 provider id
  const testing = ref<Record<string, boolean>>({})
  let inflight: Promise<void> | null = null

  const providerById = (id: string | null | undefined) => providers.value.find(p => p.id === id)
  // 某条流水线某个槽位当前装载的 { provider_id, model }；没装就是 null
  const bindingOf = (pipeline: string, slot: string) =>
    bindings.value.find(b => b.pipeline_name === pipeline && b.slot === slot) ?? null
  const kindEnabled = (kind: LlmProviderKind) =>
    apiTypes.value.length === 0 || apiTypes.value.some(t => t.kind === kind && t.enabled)

  async function load() {
    if (loaded.value) return
    inflight ??= (async () => {
      try {
        const [p, b, t] = await Promise.all([
          llmApi.listProviders(),
          llmApi.listBindings(),
          llmApi.listApiTypes().catch(() => null),
        ])
        providers.value = p.data.items
        bindings.value = b.data.items
        apiTypes.value = t?.data.items ?? []
        loaded.value = true
      } catch {
        // 拉不到（网络问题）：下次再试
      } finally {
        inflight = null
      }
    })()
    return inflight
  }
  async function reload() {
    loaded.value = false
    await load()
  }

  // 增删改之后整体重拉：服务端返回的 bindings 字段取决于装载情况，本地拼容易漏
  async function createProvider(body: LlmProviderBody) {
    const res = await llmApi.createProvider(body)
    await reload()
    return res.data
  }
  async function updateProvider(id: string, body: LlmProviderBody) {
    const res = await llmApi.updateProvider(id, body)
    await reload()
    return res.data
  }
  async function deleteProvider(id: string) {
    await llmApi.deleteProvider(id)
    await reload()
  }
  async function testProvider(id: string): Promise<LlmTestResult> {
    testing.value[id] = true
    try {
      return (await llmApi.testProvider(id)).data
    } finally {
      testing.value[id] = false
    }
  }

  // 装载改了，流水线能不能用（configured）也跟着变：连流水线列表一起刷新
  async function saveBindings(pipeline: string, items: LlmBindingInput[]) {
    await llmApi.putBindings(pipeline, items)
    await Promise.all([reload(), usePipelinesStore().reload()])
  }

  return {
    providers, bindings, apiTypes, loaded, testing,
    providerById, bindingOf, kindEnabled, load, reload,
    createProvider, updateProvider, deleteProvider, testProvider, saveBindings,
  }
})
