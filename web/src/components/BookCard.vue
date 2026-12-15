<template>
  <div class="book-card">
    <div class="cover" :class="{ clickable: canRead }" :title="canRead ? '打开阅读' : '还没有可读的译文'" @click="onOpen">
      <img v-if="novel.cover_path" :src="coverSrc" alt="cover" />
      <span v-else class="cover-fallback">{{ novel.title.slice(0, 4) }}</span>
    </div>
    <div class="title" :title="novel.title">{{ novel.title }}</div>
    <div class="author">{{ novel.author || '未知作者' }}</div>

    <div class="meta">
      <span class="badge" :class="badge.cls">{{ badge.text }}</span>
      <!-- 任务进行中 translatedBy 已经指向正在跑的那条流水线，不是现有译文的出处，这时不显示 -->
      <span v-if="!active && translatedBy && translatedChapters(summary) > 0" class="src" :title="`现有译文来自 ${translatedBy}`">{{ pipelineLabel(translatedBy) }}</span>
    </div>
    <div v-if="showBar" class="prog"><div :style="{ width: pct + '%' }"></div></div>
    <div v-if="active && job" class="job-line">{{ jobLine }}</div>

    <label v-if="pipelines.selectable" class="pipe">
      <span>流水线</span>
      <select :value="pipeline" :disabled="active" @change="onPick">
        <option v-for="p in pipelines.items" :key="p.name" :value="p.name" :title="p.description">
          {{ pipelineLabel(p.name) }}
        </option>
      </select>
    </label>

    <div class="actions">
      <template v-if="active">
        <button class="btn-ghost sm" @click="onCancel">取消任务</button>
        <button v-if="canRead" class="btn-primary sm" @click="emit('open', novel.id)">阅读</button>
      </template>
      <template v-else>
        <button v-if="canAnalyze" class="btn-ghost sm" :disabled="busy || notConfigured" title="只跑预分析（提取术语），不翻译" @click="onAnalyze">
          {{ busy ? '提交中…' : '训练' }}
        </button>
        <!-- 主按钮是重译时，现有译文仍然可读，别把入口藏掉 -->
        <button v-if="canRead && needsRetranslate" class="btn-ghost sm" @click="emit('open', novel.id)">阅读</button>
        <button v-if="primary" class="sm" :class="primary.kind" :title="primary.label" :disabled="busy || notConfigured" @click="onPrimary">
          {{ primary.label }}
        </button>
      </template>
    </div>
    <div class="actions minor">
      <button v-if="canAnalyze" class="btn-link" @click="emit('glossary', novel.id, pipeline)">术语表</button>
      <button v-if="showResume" class="btn-link" :disabled="busy || notConfigured" title="已译章节保持不动，只有剩下的章节用当前流水线翻译" @click="onResume">
        只续译剩余章节
      </button>
      <router-link v-if="notConfigured" class="btn-link warn" to="/settings" title="这条流水线还没装载 LLM provider">未装载 LLM，去设置</router-link>
      <button class="btn-link danger" @click="emit('remove', novel.id)">删除</button>
    </div>

    <ModalDialog :open="confirming" title="重新翻译" width="420px" @close="confirming = false">
      <p class="confirm-text">
        将用「{{ pipelineLabel(pipeline) }}」重新翻译《{{ novel.title }}》。
      </p>
      <p class="confirm-text">
        现有的 {{ translatedChapters(summary) }} 章译文会被清空，然后整本重译；已经提取的术语会保留。
      </p>
      <template #footer>
        <button class="btn-ghost" @click="confirming = false">先不要</button>
        <button class="btn-danger" :disabled="busy" @click="onConfirmRetranslate">清空并重译</button>
      </template>
    </ModalDialog>
  </div>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { novelsApi } from '../api/novels'
import { deriveBookState, badgeFor, progressPercentOf, translatedChapters, hasTranslation } from '../composables/useTranslationStatus'
import { modeLabel, pipelineLabel, pipelineShort, stageProgressText } from '../composables/useTaskDisplay'
import { isActive, useTasksStore } from '../stores/tasks'
import { usePipelinesStore } from '../stores/pipelines'
import { useToastStore } from '../stores/toast'
import type { NovelItem, TaskMode } from '../types'
import ModalDialog from './ModalDialog.vue'

const props = defineProps<{ novel: NovelItem }>()
const emit = defineEmits<{
  open: [id: string]
  remove: [id: string]
  // 看这张卡上选中的那条流水线提取到的术语
  glossary: [id: string, pipeline?: string]
}>()

const tasks = useTasksStore()
const pipelines = usePipelinesStore()
const toast = useToastStore()
const confirming = ref(false)

const coverSrc = computed(() => novelsApi.coverUrl(props.novel.id))
// 旧后端的列表没有章节统计：各项按 0 处理，书卡就只看任务状态
const summary = computed(() => ({
  chapter_total: props.novel.chapter_total ?? 0,
  chapter_translated: props.novel.chapter_translated ?? 0,
  chapter_pending: props.novel.chapter_pending ?? 0,
}))

const job = computed(() => tasks.jobOf(props.novel.id))
const active = computed(() => isActive(job.value?.status))
const state = computed(() => deriveBookState(job.value, summary.value))
const badge = computed(() => badgeFor(state.value, job.value, summary.value))
const pct = computed(() => progressPercentOf(state.value, job.value, summary.value))
const showBar = computed(() => active.value || translatedChapters(summary.value) > 0)
const canRead = computed(() => hasTranslation(summary.value))
const busy = computed(() => tasks.isStarting(props.novel.id))

// 现有译文出自哪条流水线；这本书现在选的是哪条。
// 没在这张卡上另选时，默认就跟着现有译文走：读和续译都不该逼人重译
const translatedBy = computed(() => tasks.pipelineOf(props.novel.id))
const pipeline = computed(() =>
  pipelines.selected(props.novel.id, translatedChapters(summary.value) > 0 ? translatedBy.value : undefined))
const canAnalyze = computed(() => !!pipeline.value && pipelines.supportsAnalysis(pipeline.value))
// 这条流水线的 LLM 槽位还没装载：任何会发起任务按钮都不能点，引导去设置页
const notConfigured = computed(() => !!pipeline.value && !pipelines.isConfigured(pipeline.value))

const jobLine = computed(() => {
  const j = job.value
  if (!j) return ''
  return [modeLabel(j.mode), pipelineLabel(j.pipeline_name), stageProgressText(j)].filter(Boolean).join(' · ')
})

// 现有译文不是当前选的这条流水线产出的：要用它就得整本重译
const needsRetranslate = computed(() =>
  !!pipeline.value && !!translatedBy.value && translatedBy.value !== pipeline.value
  && translatedChapters(summary.value) > 0)
const remaining = computed(() => summary.value.chapter_pending > 0)

interface PrimaryAction { label: string; kind: 'btn-primary' | 'btn-danger'; run: () => void }
const primary = computed<PrimaryAction | null>(() => {
  const read: PrimaryAction = { label: '阅读', kind: 'btn-primary', run: () => emit('open', props.novel.id) }
  if (!remaining.value) {
    // 已经全部译完：只有换了流水线才有事可做
    if (needsRetranslate.value) {
      return { label: `用「${pipelineShort(pipeline.value)}」重译`, kind: 'btn-danger', run: () => { confirming.value = true } }
    }
    return canRead.value ? read : null
  }
  if (needsRetranslate.value) {
    return { label: `换「${pipelineShort(pipeline.value)}」重译`, kind: 'btn-danger', run: () => { confirming.value = true } }
  }
  return {
    label: translatedChapters(summary.value) > 0 ? '继续翻译' : '开始翻译',
    kind: 'btn-primary',
    run: () => { void run('translate') },
  }
})
// 换了流水线、但书还没译完：也可以不重译，只让剩下的章节用新流水线
const showResume = computed(() => needsRetranslate.value && remaining.value)

// 失败提示（比如这本书已有别的任务在跑）由请求层的拦截器统一弹出，这里只管收尾
async function run(mode: TaskMode) {
  // 真正用过哪条流水线，之后新上传的书就默认用它
  if (pipeline.value) pipelines.markUsed(pipeline.value)
  const res = await tasks.start(props.novel.id, { pipeline: pipeline.value, mode }).catch(() => null)
  if (res?.reused) toast.show('这本书已有任务在进行，已沿用该任务')
}
function onAnalyze() { void run('analyze') }
function onPrimary() { primary.value?.run() }
function onResume() { void run('translate') }
async function onConfirmRetranslate() {
  confirming.value = false
  await run('retranslate')
}
async function onCancel() {
  await tasks.cancel(props.novel.id).catch(() => null)
}
function onPick(e: Event) {
  pipelines.pick((e.target as HTMLSelectElement).value, props.novel.id)
}
function onOpen() {
  if (canRead.value) emit('open', props.novel.id)
}
</script>

<style scoped>
.book-card { background: var(--paper-card); border: 1px solid var(--border); border-radius: 10px;
  padding: 14px; display: flex; flex-direction: column; gap: 6px; }
.cover { position: relative; height: 160px; background: var(--paper-deep); border-radius: 6px;
  display: flex; align-items: center; justify-content: center; overflow: hidden; }
.cover.clickable { cursor: pointer; }
.cover img { width: 100%; height: 100%; object-fit: cover; }
.cover-fallback { font-size: 18px; color: var(--ink-soft); }
.title { font-size: 14px; font-weight: 600; color: var(--ink); line-height: 1.3;
  display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
.author { font-size: 12px; color: var(--ink-soft); }
.meta { display: flex; align-items: center; gap: 6px; min-height: 18px; }
.src { font-size: 11px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
/* 任务行不省略：窄书卡上折行（最多两行），进度数字不能被截掉 */
.job-line { font-size: 12px; line-height: 1.5; color: var(--ink-soft); display: -webkit-box;
  -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
.pipe { display: flex; align-items: center; gap: 6px; font-size: 12px; color: var(--ink-soft); }
.pipe select { flex: 1; min-width: 0; padding: 4px 6px; font-size: 12px; }
/* 按钮里的字不断开，放不下就整个换到下一行（flex-shrink 为 0，按内容宽度排）；
   max-width 兜住名字特别长的流水线：最宽到卡片边缘，再长打省略号 */
.actions { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 2px; }
.actions .sm { flex: 1 0 auto; max-width: 100%; font-size: 12px; padding: 5px 10px;
  white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.actions.minor { justify-content: center; flex-wrap: wrap; }
.btn-link.warn { color: var(--danger); display: inline-block; }
.confirm-text { font-size: 14px; line-height: 1.7; color: var(--ink); margin-bottom: 10px; }
</style>
