<template>
  <ModalDialog :open="open" :title="title ? `术语表 · ${title}` : '术语表'" width="760px" @close="emit('close')">
    <div class="gloss-bar">
      <input v-model="query" placeholder="搜索原文、译文或说明" />
      <select v-if="glossaryPipelines.length > 1" :value="pipeline" @change="onPick">
        <option v-for="p in glossaryPipelines" :key="p" :value="p">{{ pipelineLabel(p) }}</option>
      </select>
    </div>

    <form v-if="editable" class="gloss-add" @submit.prevent="onAdd">
      <input v-model="form.source" placeholder="原文" required />
      <input v-model="form.target" placeholder="译文" required />
      <input v-model="form.note" placeholder="说明（可选）" />
      <button class="btn-ghost sm" :disabled="saving">{{ saving ? '保存中…' : '添加' }}</button>
    </form>

    <p v-if="error" class="empty">术语表加载失败，请稍后重试。</p>
    <p v-else-if="loading" class="empty">加载中…</p>
    <template v-else-if="data">
      <table v-if="filtered.length" class="terms">
        <thead>
          <tr><th>原文</th><th>译文</th><th>说明</th><th>来源</th><th v-if="editable"></th></tr>
        </thead>
        <tbody>
          <tr v-for="t in filtered" :key="`${t.origin}-${t.id}-${t.source}`" :class="{ user: t.origin === 'user' }">
            <td class="src">{{ t.source || '—' }}</td>
            <td>{{ t.target || '—' }}</td>
            <td class="note">{{ t.note || '' }}</td>
            <td class="origin">{{ t.origin === 'user' ? '用户' : '提取' }}</td>
            <td v-if="editable" class="ops">
              <button v-if="t.origin === 'user'" class="btn-link danger" @click="onDelete(t)">删除</button>
            </td>
          </tr>
        </tbody>
      </table>
      <p v-else class="empty">
        还没有术语。<template v-if="firstAction">先在书卡上运行「{{ firstAction }}」。</template>
      </p>
      <p class="gloss-foot">术语 {{ data.terms.length }} 条 · 用户术语 {{ userCount }} 条（翻译时优先于同原文的提取术语）。</p>
    </template>
  </ModalDialog>
</template>

<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue'
import { pipelinesApi } from '../api/pipelines'
import { pipelineLabel } from '../composables/useTaskDisplay'
import { usePipelinesStore } from '../stores/pipelines'
import { useToastStore } from '../stores/toast'
import type { Glossary, GlossaryTerm } from '../types'
import ModalDialog from './ModalDialog.vue'

const props = defineProps<{ open: boolean; novelId: string; title?: string; pipeline?: string }>()
const emit = defineEmits<{ close: [] }>()

const pipelines = usePipelinesStore()
const toast = useToastStore()
const data = ref<Glossary | null>(null)
const loading = ref(false)
const saving = ref(false)
const error = ref(false)
const query = ref('')
const form = reactive({ source: '', target: '', note: '' })
// 在弹窗里选的流水线只影响这次查看，不改动书卡上「翻译用哪条流水线」的选择；
// 打开时以调用方指定的为准（比如从任务面板进来时看那条任务用的流水线），否则用书卡当前选的
const chosen = ref<string | null>(null)
// 快速切换流水线时只认最后一次请求的结果
let requestSeq = 0

// 只有用术语表的流水线才有术语可看
const glossaryPipelines = computed(() => pipelines.items.filter(p => pipelines.hasGlossary(p.name)).map(p => p.name))
const pipeline = computed(() => {
  const wanted = chosen.value ?? pipelines.selected(props.novelId)
  return wanted && glossaryPipelines.value.includes(wanted) ? wanted : glossaryPipelines.value[0]
})
const editable = computed(() => !!pipeline.value && !!data.value?.editable && pipelines.glossaryEditable(pipeline.value))
const userCount = computed(() => data.value?.terms.filter(t => t.origin === 'user').length ?? 0)
const firstAction = computed(() => (pipeline.value ? pipelines.actionsOf(pipeline.value)[0]?.label : ''))
const filtered = computed(() => {
  const all = data.value?.terms ?? []
  const q = query.value.trim().toLowerCase()
  if (!q) return all
  return all.filter(t => [t.source, t.target, t.note ?? ''].some(field => field.toLowerCase().includes(q)))
})

async function load() {
  if (!props.novelId || !pipeline.value) return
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

async function onAdd() {
  if (!form.source.trim() || !form.target.trim() || !pipeline.value) return
  saving.value = true
  try {
    await pipelinesApi.upsertGlossary(props.novelId, pipeline.value, {
      source: form.source.trim(), target: form.target.trim(), note: form.note.trim() || undefined,
    })
    Object.assign(form, { source: '', target: '', note: '' })
    await load()
  } catch {
    toast.show('术语保存失败')
  } finally {
    saving.value = false
  }
}

async function onDelete(term: GlossaryTerm) {
  if (!pipeline.value) return
  try {
    await pipelinesApi.deleteGlossary(props.novelId, pipeline.value, term.id)
    await load()
  } catch {
    toast.show('术语删除失败')
  }
}

function onPick(e: Event) {
  chosen.value = (e.target as HTMLSelectElement).value
  void load()
}

watch(() => props.open, async open => {
  if (open) {
    void pipelines.load()
    chosen.value = props.pipeline ?? null
    query.value = ''
    Object.assign(form, { source: '', target: '', note: '' })
    await pipelines.load()
    void load()
  }
}, { immediate: true })
</script>

<style scoped>
.gloss-bar { display: flex; gap: 8px; margin-bottom: 12px; }
.gloss-bar input { flex: 1; }
.gloss-bar select { max-width: 240px; }
.gloss-add { display: flex; gap: 8px; margin-bottom: 12px; }
.gloss-add input { flex: 1; min-width: 0; }
.terms { width: 100%; border-collapse: collapse; font-size: 13px; }
.terms th { text-align: left; font-weight: 600; color: var(--ink-soft); padding: 6px 8px; border-bottom: 1px solid var(--border); }
.terms td { padding: 6px 8px; border-bottom: 1px solid var(--border); vertical-align: top; color: var(--ink); }
.terms tr.user td { background: rgba(139, 111, 71, .07); }
.terms .src { font-weight: 600; white-space: nowrap; }
.terms .note { color: var(--ink-soft); }
.terms .origin { color: var(--muted); white-space: nowrap; font-size: 12px; }
.terms .ops { white-space: nowrap; text-align: right; }
.empty { text-align: center; color: var(--ink-soft); padding: 40px 0; font-size: 14px; line-height: 1.8; }
.gloss-foot { margin-top: 12px; font-size: 12px; color: var(--muted); line-height: 1.7; }
</style>
