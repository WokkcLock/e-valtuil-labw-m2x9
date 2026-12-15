import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { pipelinesApi } from '../api/pipelines'
import type { PipelineAction, PipelineInfo } from '../types'

const CHOICE_KEY = 'elab.pipeline'

function savedChoice(): string | null {
  try { return localStorage.getItem(CHOICE_KEY) } catch { return null }
}

export const usePipelinesStore = defineStore('pipelines', () => {
  const items = ref<PipelineInfo[]>([])
  // 服务端配置的默认流水线；后端在它为空时退回 bootstrap_qa
  const active = ref('')
  const loaded = ref(false)
  // 最近一次开始任务时用的流水线，跨会话记住；只作为「还没在这张卡上另选」时的默认值之一
  const choice = ref<string | null>(savedChoice())
  // 在某本书的书卡上单独选过的流水线（只影响这本书，本次会话内有效）
  const perNovel = ref<Map<string, string>>(new Map())
  let inflight: Promise<void> | null = null

  // 列表拉到之前不给界面展示选择器：请求里也就不带 pipeline_name，交给服务端用默认流水线
  const selectable = computed(() => loaded.value && items.value.length > 0)
  const known = (name: string) => items.value.some(p => p.name === name)
  const infoOf = (name: string) => items.value.find(p => p.name === name)
  // 这条流水线可以单独运行的动作（预分析、提取术语……），旧后端没有就是空
  function actionsOf(name: string): PipelineAction[] {
    return infoOf(name)?.actions ?? []
  }
  function hasGlossary(name: string): boolean {
    return infoOf(name)?.capabilities?.glossary ?? false
  }
  // 术语表能不能让用户改；旧后端没有这个字段，不拦
  function glossaryEditable(name: string): boolean {
    return infoOf(name)?.capabilities?.glossary_editable ?? true
  }
  // 这条流水线的槽位是否都装载了 LLM provider；旧后端没有这个字段，不拦
  function isConfigured(name: string): boolean {
    return infoOf(name)?.configured ?? true
  }

  // 某本书该用的流水线，优先级从高到低：
  //   1. 在这本书的书卡上单独选过的
  //   2. `translatedBy`：出现有译文的那条流水线（调用方只在书已有译文时传）——读和续译都不该逼人重译
  //   3. 最近一次开始任务时用的
  //   4. 服务端默认
  // 选过的名称已经不存在（换了后端）时跳到下一档。拿不到流水线列表时返回 undefined。
  function selected(novelId: string, translatedBy?: string): string | undefined {
    if (!selectable.value) return undefined
    const own = perNovel.value.get(novelId)
    if (own && known(own)) return own
    if (translatedBy && known(translatedBy)) return translatedBy
    if (choice.value && known(choice.value)) return choice.value
    return active.value || items.value[0]?.name
  }

  // 在书卡上选：只改这本书的选择，别的书卡不受影响
  function pick(name: string, novelId: string) {
    perNovel.value.set(novelId, name)
  }

  // 真的用这条流水线开始任务了：记下来，之后新上传的书默认用它
  function markUsed(name: string) {
    choice.value = name
    try { localStorage.setItem(CHOICE_KEY, name) } catch { /* 隐私模式下存不了，只在本会话内生效 */ }
  }

  async function load() {
    if (loaded.value) return
    // 多个组件同时触发时共用一次请求
    inflight ??= (async () => {
      try {
        const res = await pipelinesApi.list()
        items.value = res.data.items
        active.value = res.data.active
        loaded.value = true
        if (choice.value && !known(choice.value)) choice.value = null
      } catch {
        // 拉不到（旧后端或网络问题）：下次再试
      } finally {
        inflight = null
      }
    })()
    return inflight
  }

  // 装载变了之后让 configured 重新算：丢掉缓存再拉一次
  async function reload() {
    loaded.value = false
    await load()
  }

  // active / loaded / choice 只在 store 内部用，不对外暴露
  return { items, selectable, selected, pick, markUsed, load, reload, actionsOf, hasGlossary, glossaryEditable, isConfigured }
})