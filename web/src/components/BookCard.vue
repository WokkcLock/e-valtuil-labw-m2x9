<template>
  <div class="book-card">
    <!-- 封面随时能点开：没译文时阅读器显示原文 -->
    <div class="cover" title="打开阅读" @click="emit('open', novel.id)">
      <img v-if="novel.cover_path" :src="coverSrc" alt="cover" />
      <span v-else class="cover-fallback">{{ novel.title.slice(0, 4) }}</span>
    </div>
    <div class="body">
      <div class="title" :title="novel.title">{{ novel.title }}</div>
      <div class="author">{{ novel.author || '未知作者' }}</div>

      <div class="meta">
        <span class="badge" :class="badge.cls">{{ badge.text }}</span>
        <!-- 译文是别的流水线出的：提醒一下这本书其实有译文，换回去就能读 -->
        <span v-if="otherSources.length" class="src" :title="`已有 ${otherSources.map(pipelineLabel).join('、')} 的译文`">
          {{ otherSources.map(pipelineShort).join(' / ') }}
        </span>
      </div>
      <div v-if="showBar" class="prog"><div :style="{ width: pct + '%' }"></div></div>
      <div v-if="active && job" class="job-line">{{ jobLine }}</div>
    </div>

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
      </template>
      <template v-else>
        <!-- 流水线自己声明的动作（预分析、提取术语……）：动作键就是任务的 mode -->
        <button v-for="action in actions" :key="action.key" class="btn-ghost sm" :disabled="blocked"
                :title="action.description" @click="run(action.key)">
          {{ action.label }}
        </button>
        <button v-if="primary" class="sm" :class="primary.kind" :disabled="blocked" @click="primary.run">
          {{ primary.label }}
        </button>
      </template>
      <!-- 没译文也能读：未译章节在阅读器里显示原文，所以这个按钮永远在 -->
      <button class="sm" :class="canRead ? 'btn-primary' : 'btn-ghost'" :title="readTitle" @click="emit('open', novel.id)">阅读</button>
    </div>
    <div class="actions minor">
      <button v-if="!active && canRetranslate" class="btn-link" :disabled="blocked" @click="confirming = true">重译</button>
      <button v-if="pipeline && pipelines.hasGlossary(pipeline)" class="btn-link" @click="emit('glossary', novel.id, pipeline)">术语表</button>
      <router-link v-if="notConfigured" class="btn-link warn" to="/settings" title="这条流水线还没装载 LLM provider">未装载 LLM，去设置</router-link>
      <!-- 拿不到流水线列表就不知道该发给谁：说明一下为什么按钮点不了 -->
      <span v-else-if="!pipeline" class="btn-link warn">流水线列表加载失败，刷新重试</span>
      <button class="btn-link danger" @click="emit('remove', novel.id)">删除</button>
    </div>

    <ModalDialog :open="confirming" title="重新翻译" width="420px" @close="confirming = false">
      <p class="confirm-text">
        将清空「{{ pipelineLabel(pipeline) }}」在《{{ novel.title }}》上的 {{ translatedChapters(summary) }} 章译文并整本重译；已提取的术语与预分析结果会保留。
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
import type { NovelItem, PipelineAction, PipelineChapterSummary, TaskMode } from '../types'
import ModalDialog from './ModalDialog.vue'

const props = defineProps<{ novel: NovelItem }>()
const emit = defineEmits<{
  open: [id: string]
  remove: [id: string]
  // 看这张卡上选中的那条流水线提取到的术语
  glossary: [id: string, pipeline: string]
}>()

const tasks = useTasksStore()
const pipelines = usePipelinesStore()
const toast = useToastStore()
const confirming = ref(false)

const coverSrc = computed(() => novelsApi.coverUrl(props.novel.id))

// 没在这张卡上另选时，默认跟着现有译文走：读和续译都不该逼人重译
const translatedBy = computed(() => props.novel.translations?.find(t => t.chapter_translated > 0)?.pipeline_name)
const pipeline = computed(() => pipelines.selected(props.novel.id, translatedBy.value))

// 这条流水线在这本书上的翻译概况；还没出现过译文（或旧后端没有统计）时按全书待译算
function summaryFor(name: string | undefined): PipelineChapterSummary {
  return props.novel.translations?.find(t => t.pipeline_name === name)
    ?? { pipeline_name: name ?? '', chapter_total: props.novel.chapter_total ?? 0, chapter_translated: 0, chapter_pending: props.novel.chapter_total ?? 0 }
}
const summary = computed(() => summaryFor(pipeline.value))
const canRead = computed(() => hasTranslation(summary.value))
const readTitle = computed(() => canRead.value ? '打开阅读' : '还没有译文，先读原文')
// 别的流水线已经出的译文
const otherSources = computed(() =>
  (props.novel.translations ?? []).filter(t => t.pipeline_name !== pipeline.value && t.chapter_translated > 0).map(t => t.pipeline_name))

const job = computed(() => tasks.jobOf(props.novel.id))
// 这本书的任务是不是所选流水线的
const ownJob = computed(() => (job.value?.pipeline_name === pipeline.value ? job.value : undefined))
const active = computed(() => isActive(job.value?.status))
// 别的流水线的任务在跑：只提示，不拿它的进度当这条流水线的
const foreignActive = computed(() => active.value && !ownJob.value)

const state = computed(() => deriveBookState(ownJob.value, summary.value))
const badge = computed(() => foreignActive.value && job.value
  ? { text: `${pipelineShort(job.value.pipeline_name)}任务进行中`, cls: 'b-run' }
  : badgeFor(state.value, ownJob.value, summary.value))
const pct = computed(() => progressPercentOf(state.value, ownJob.value, summary.value))
const showBar = computed(() => !foreignActive.value && (active.value || translatedChapters(summary.value) > 0))

const busy = computed(() => tasks.isStarting(props.novel.id))
const actions = computed<PipelineAction[]>(() => (pipeline.value ? pipelines.actionsOf(pipeline.value) : []))
// 这条流水线的 LLM 槽位还没装载：任何会发起任务的按钮都不能点，引导去设置页
const notConfigured = computed(() => !!pipeline.value && !pipelines.isConfigured(pipeline.value))
// 拿不到流水线列表就不知道该发给谁：同样不能发起任务
const blocked = computed(() => busy.value || notConfigured.value || !pipeline.value)
const canRetranslate = computed(() => translatedChapters(summary.value) > 0)

const jobLine = computed(() => {
  const j = job.value
  if (!j) return ''
  const info = pipelines.items.find(p => p.name === j.pipeline_name) ?? null
  return [modeLabel(j.mode, info), pipelineLabel(j.pipeline_name), stageProgressText(j)].filter(Boolean).join(' · ')
})

interface PrimaryAction { label: string; kind: 'btn-primary'; run: () => void }
const primary = computed<PrimaryAction | null>(() => {
  if (summary.value.chapter_pending > 0) {
    return {
      label: translatedChapters(summary.value) > 0 ? '继续翻译' : '开始翻译',
      kind: 'btn-primary',
      run: () => { void run('translate') },
    }
  }
  return null
})

// 失败提示（比如这本书已有别的任务在跑）由请求层的拦截器统一弹出，这里只管收尾
async function run(mode: TaskMode) {
  if (!pipeline.value) return
  // 真正用过哪条流水线，之后新上传的书就默认用它
  pipelines.markUsed(pipeline.value)
  const res = await tasks.start(props.novel.id, { pipeline: pipeline.value, mode }).catch(() => null)
  if (res?.reused) toast.show('这本书已有任务在进行，已沿用该任务')
}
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
</script>

<style scoped>
.book-card { background: var(--paper-card); border: 1px solid var(--border); border-radius: 10px;
  padding: 14px; display: flex; flex-direction: column; gap: 6px; }
/* 封面右边的书名 / 作者 / 状态 / 进度：手机上和封面并排 */
.body { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
.cover { position: relative; height: 160px; background: var(--paper-deep); border-radius: 6px;
  display: flex; align-items: center; justify-content: center; overflow: hidden; cursor: pointer; }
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

/* 手机：横排书卡——封面在左，书名等信息在右，流水线和按钮在下方一行 */
@media (max-width: 768px) {
  .book-card { display: grid; grid-template-columns: 72px 1fr; column-gap: 12px; row-gap: 8px; }
  .cover { grid-row: 1; height: 104px; }
  .body { grid-column: 2; grid-row: 1; }
  .pipe, .actions, .actions.minor { grid-column: 1 / -1; }
  .actions .sm { flex: 1 1 auto; }
}
</style>
