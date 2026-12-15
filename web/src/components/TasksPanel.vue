<template>
  <ModalDialog :open="open" title="任务" width="880px" @close="emit('close')">
    <div class="tasks-bar">
      <!-- 自动刷新失败时手里还有上一次的列表：留着它，只在顶栏说明一下 -->
      <span class="hint">
        {{ activeCount }} 个进行中 · 共 {{ total }} 个任务<template v-if="error && items.length"> · 刷新失败，下面是上一次的结果</template>
      </span>
      <button class="btn-ghost sm" :disabled="loading" @click="load">刷新</button>
    </div>

    <p v-if="error && !items.length" class="empty">任务列表加载失败，请稍后重试。</p>
    <p v-else-if="loading && !items.length" class="empty">加载中…</p>
    <p v-else-if="!items.length" class="empty">还没有任务。在书卡上点「开始翻译」。</p>
    <ul v-else class="jobs">
      <li v-for="job in items" :key="job.job_id" class="job">
        <div class="job-main">
          <div class="job-title">
            <strong class="name" :title="job.novel_title || '小说已被删除'">{{ job.novel_title || '小说已被删除' }}</strong>
            <span class="badge" :class="statusClass(job.status)">{{ statusLabel(job.status) }}</span>
            <span class="tag">{{ modeLabel(job.mode, pipelines.items.find(p => p.name === job.pipeline_name)) }}</span>
            <span class="tag">{{ pipelineLabel(job.pipeline_name) }}</span>
          </div>
          <!-- 已完成的任务进度条补满；其余照任务自己上报的数字 -->
          <div class="prog"><div :style="{ width: (job.status === 'done' ? 100 : progressPct(job.progress)) + '%' }"></div></div>
          <div class="job-sub">
            <template v-if="job.status !== 'done' && stageProgressText(job)">{{ stageProgressText(job) }} · </template>
            开始于 {{ formatTime(job.created_at) }} ·
            {{ isActive(job.status) ? `已用时 ${formatElapsed(job.created_at)}` : `用时 ${formatElapsed(job.created_at, job.updated_at)}` }}
          </div>
        </div>
        <div class="job-actions">
          <button v-if="isActive(job.status)" class="btn-ghost sm" @click="cancel(job)">取消</button>
          <!-- 看这条任务的流水线提取到的术语；任务在不在跑都能看 -->
          <button v-if="pipelines.hasGlossary(job.pipeline_name)" class="btn-ghost sm" @click="emit('glossary', job.novel_id, job.pipeline_name)">
            术语表
          </button>
          <button class="btn-ghost sm" @click="emit('open', job.novel_id)">打开</button>
        </div>
      </li>
    </ul>
  </ModalDialog>
</template>

<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { tasksApi } from '../api/tasks'
import {
  formatElapsed, formatTime, modeLabel, pipelineLabel, progressPct, stageProgressText, statusClass, statusLabel,
} from '../composables/useTaskDisplay'
import { isActive, useTasksStore } from '../stores/tasks'
import { usePipelinesStore } from '../stores/pipelines'
import type { TaskListItem } from '../types'
import ModalDialog from './ModalDialog.vue'

const props = defineProps<{ open: boolean }>()
const emit = defineEmits<{
  close: []
  open: [novelId: string]
  glossary: [novelId: string, pipeline: string]
}>()

const tasks = useTasksStore()
// 「术语表」按钮和动作标签要看流水线的声明
const pipelines = usePipelinesStore()
void pipelines.load()
const items = ref<TaskListItem[]>([])
const total = ref(0)
const loading = ref(false)
const error = ref(false)
const REFRESH_MS = 5000
let timer: ReturnType<typeof setInterval> | null = null
let requestSeq = 0

const activeCount = computed(() => items.value.filter(job => isActive(job.status)).length)

async function load() {
  const seq = ++requestSeq
  loading.value = true
  error.value = false
  try {
    const res = await tasksApi.list(1, 100)
    if (seq !== requestSeq) return
    items.value = res.data.items
    total.value = res.data.total
  } catch {
    if (seq === requestSeq) error.value = true
  } finally {
    if (seq === requestSeq) loading.value = false
  }
}

// 走 tasks store 取消：书卡上这条任务的状态会立刻跟着变
async function cancel(job: TaskListItem) {
  await tasks.cancel(job.novel_id, job.job_id).catch(() => null)
  await load()
}

// 面板打开期间每 5 秒刷新一次；书卡上的进度由 tasks store 轮询，这里只管列表
function startTimer() {
  stopTimer()
  timer = setInterval(() => { void load() }, REFRESH_MS)
}
function stopTimer() {
  if (timer) { clearInterval(timer); timer = null }
}

watch(() => props.open, open => {
  if (open) {
    void load()
    startTimer()
  } else {
    stopTimer()
  }
}, { immediate: true })
onUnmounted(stopTimer)
</script>

<style scoped>
.tasks-bar { display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; }
.hint { font-size: 13px; color: var(--ink-soft); }
.sm { font-size: 12px; padding: 4px 10px; }
.empty { text-align: center; color: var(--ink-soft); padding: 48px 0; font-size: 14px; }
.jobs { list-style: none; display: flex; flex-direction: column; gap: 10px; }
.job { display: flex; gap: 14px; align-items: center; padding: 10px 12px; background: var(--paper);
  border: 1px solid var(--border); border-radius: 8px; }
.job-main { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 6px; }
.job-title { display: flex; align-items: center; gap: 6px; min-width: 0; flex-wrap: wrap; }
.job-title .name { font-size: 14px; color: var(--ink); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 40%; }
.tag { font-size: 11px; color: var(--ink-soft); background: var(--paper-deep); border-radius: 4px; padding: 2px 6px; white-space: nowrap; }
.job-sub { font-size: 12px; color: var(--muted); }
.job-actions { display: flex; gap: 6px; flex-shrink: 0; }
</style>
