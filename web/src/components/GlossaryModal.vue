<template>
  <ModalDialog :open="open" :title="title ? `术语表 · ${title}` : '术语表'" width="760px" @close="emit('close')">
    <div class="gloss-bar">
      <input v-model="query" placeholder="搜索原文、译文或说明" />
      <select v-if="pipelines.selectable" :value="pipeline" @change="onPick">
        <option v-for="p in pipelines.items" :key="p.name" :value="p.name">{{ pipelines.pipelineLabel(p.name) }}</option>
      </select>
    </div>

    <p v-if="error" class="empty">术语表加载失败，请稍后重试。</p>
    <p v-else-if="loading" class="empty">加载中…</p>
    <template v-else-if="data">
      <table v-if="filtered.length" class="terms">
        <thead>
          <tr><th>原文</th><th>译文</th><th>说明</th><th>来源</th></tr>
        </thead>
        <tbody>
          <tr v-for="(t, i) in filtered" :key="`${t.origin}-${i}`" :class="{ user: t.origin !== 'pipeline' }">
            <td class="src">{{ t.source || '—' }}</td>
            <td>{{ t.target || '—' }}</td>
            <td class="note">{{ t.note }}</td>
            <td class="origin">{{ originLabel(t) }}</td>
          </tr>
        </tbody>
      </table>
      <p v-else class="empty">
        {{ data.terms.length + data.user_terms.length ? '没有匹配的术语。'
          : '还没有术语。先在书卡上点「训练」，流水线会从全书原文里提取人名、地名和固定译法。' }}
      </p>
      <p class="gloss-foot">
        提取术语 {{ data.terms.length }} 条（{{ pipelineLabel(data.pipeline) }}） · 用户术语 {{ data.user_terms.length }} 条。
        用户术语翻译时优先于同原文的提取术语。
      </p>
    </template>
  </ModalDialog>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { pipelinesApi } from '../api/pipelines'
import { pipelineLabel } from '../composables/useTaskDisplay'
import { usePipelinesStore } from '../stores/pipelines'
import type { Glossary, GlossaryTerm } from '../types'
import ModalDialog from './ModalDialog.vue'

const props = defineProps<{ open: boolean; novelId: string; title?: string; pipeline?: string }>()
const emit = defineEmits<{ close: [] }>()

const pipelines = usePipelinesStore()
const data = ref<Glossary | null>(null)
const loading = ref(false)
const error = ref(false)
const query = ref('')
// 在弹窗里选的流水线只影响这次查看，不改动书卡上「翻译用哪条流水线」的选择；
// 打开时以调用方指定的为准（比如从任务面板进来时看那条任务用的流水线），否则用书卡当前选的
const chosen = ref<string | null>(null)
// 快速切换流水线时只认最后一次请求的结果
let requestSeq = 0

const pipeline = computed(() => chosen.value ?? pipelines.selected(props.novelId))
const filtered = computed(() => {
  const all = [...(data.value?.user_terms ?? []), ...(data.value?.terms ?? [])]
  const q = query.value.trim().toLowerCase()
  if (!q) return all
  return all.filter(t => [t.source, t.target, t.note].some(field => field.toLowerCase().includes(q)))
})

const TERM_TYPE_LABELS: Record<string, string> = {
  person: '人物', place: '地点', term: '术语', style: '文风', alias: '别名',
}
function originLabel(term: GlossaryTerm): string {
  if (term.origin === 'pipeline') return '提取'
  const kind = term.term_type ? TERM_TYPE_LABELS[term.term_type] : undefined
  return kind ? `用户 · ${kind}` : '用户'
}

async function load() {
  if (!props.novelId) return
  const seq = ++requestSeq
  loading.value = true
  error.value = false
  data.value = null
  try {
    const res = await pipelinesApi.glossary(props.novelId, pipeline.value)
    if (seq === requestSeq) data.value = res.data
  } catch {
    if (seq === requestSeq) error.value = true
  } finally {
    if (seq === requestSeq) loading.value = false
  }
}

function onPick(e: Event) {
  chosen.value = (e.target as HTMLSelectElement).value
  void load()
}

watch(() => props.open, open => {
  if (open) {
    chosen.value = props.pipeline ?? null
    query.value = ''
    void load()
  }
}, { immediate: true })
</script>

<style scoped>
.gloss-bar { display: flex; gap: 8px; margin-bottom: 12px; }
.gloss-bar input { flex: 1; }
.gloss-bar select { max-width: 240px; }
.terms { width: 100%; border-collapse: collapse; font-size: 13px; }
.terms th { text-align: left; font-weight: 600; color: var(--ink-soft); padding: 6px 8px; border-bottom: 1px solid var(--border); }
.terms td { padding: 6px 8px; border-bottom: 1px solid var(--border); vertical-align: top; color: var(--ink); }
.terms tr.user td { background: rgba(139, 111, 71, .07); }
.terms .src { font-weight: 600; white-space: nowrap; }
.terms .note { color: var(--ink-soft); }
.terms .origin { color: var(--muted); white-space: nowrap; font-size: 12px; }
.empty { text-align: center; color: var(--ink-soft); padding: 40px 0; font-size: 14px; line-height: 1.8; }
.gloss-foot { margin-top: 12px; font-size: 12px; color: var(--muted); line-height: 1.7; }
</style>
