<template>
  <aside class="toc-side">
    <router-link to="/" class="back">‹ 返回书架</router-link>
    <div class="toc-title" :title="reader.title">{{ reader.title }}</div>
    <div v-if="job" class="toc-job" :title="jobLine">{{ jobLine }}</div>
    <div
      v-for="item in reader.toc" :key="item.id"
      class="ch" :class="{ act: item.chapter_idx === reader.currentIdx }"
      :title="item.title ? `${item.title} · ${statusText(item)}` : statusText(item)"
      @click="emit('select', item.chapter_idx)"
    >
      <span class="ch-name">{{ item.title || `第 ${item.chapter_idx + 1} 章` }}</span>
      <span class="dot" :class="dotClass(item)"></span>
    </div>
  </aside>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { useReaderStore } from '../stores/reader'
import { isActive, useTasksStore } from '../stores/tasks'
import type { TocItem } from '../types'
import { isSkipped } from '../composables/useTranslationStatus'
import { usePipelinesStore } from '../stores/pipelines'
import { modeLabel, pipelineLabel, stageProgressText, stageLabel } from '../composables/useTaskDisplay'

const reader = useReaderStore()
const tasks = useTasksStore()
const pipelines = usePipelinesStore()
const emit = defineEmits<{ select: [idx: number] }>()

// 圆点：绿 = 已有译文，黄 = 正在翻译，灰 = 还没有
function dotClass(item: TocItem): string {
  const status = item.translation_status
  if (status === 'qa_failed') return 'on warn'
  if (status === 'translated') return 'on'
  if (status === 'translating' || status === 'premium_translate_running') return 'run'
  // 插画、版权页这类不译但能看的章节：空心点
  if (isSkipped(item)) return 'skip'
  return ''
}

function statusText(item: TocItem): string {
  const status = item.translation_status
  if (status === 'translated') return '已译'
  if (status === 'qa_failed') return '已译（未通过质检）'
  if (status === 'translating' || status === 'premium_translate_running') return '翻译中'
  if (isSkipped(item)) return '无需翻译'
  return '未翻译'
}

// 这本书还有任务在跑时，在目录顶部显示它的进度
const job = computed(() => tasks.jobOf(reader.novelId))
const jobLine = computed(() => {
  const j = job.value
  if (!j || !isActive(j.status)) return ''
  if (j.status === 'queued') return '排队中'
  // 阶段叫法（预分析中 / 提取术语中 / 翻译中）由任务上报的 stage 决定，动作名用流水线声明的 label
  const info = pipelines.items.find(p => p.name === j.pipeline_name) ?? null
  const progress = stageProgressText(j)
  return [stageLabel(j), pipelineLabel(j.pipeline_name), modeLabel(j.mode, info), progress].filter(Boolean).join(' · ')
})
</script>

<style scoped>
.toc-side { width: 250px; background: var(--paper-deep); padding: 16px 12px; border-right: 1px solid var(--border);
  /* 钉在视口左侧：滚动正文时目录不动；目录过长时内部独立滚动 */
  position: sticky; top: 0; align-self: flex-start; height: 100vh; overflow-y: auto; }
.back { display: block; font-size: 13px; margin-bottom: 10px; }
.toc-title { font-size: 14px; font-weight: 600; color: var(--ink); margin-bottom: 8px;
  overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.toc-job { font-size: 12px; color: var(--warn); margin-bottom: 10px; padding: 6px 8px; background: rgba(240, 224, 192, .55);
  border-radius: 6px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ch { display: flex; justify-content: space-between; align-items: center; padding: 8px 10px; border-radius: 6px; cursor: pointer; font-size: 13px; color: var(--ink-soft); margin-bottom: 2px; }
.ch:hover { background: var(--paper-card); }
.ch.act { background: var(--accent); color: var(--paper); }
.ch-name { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.dot { width: 7px; height: 7px; border-radius: 50%; background: var(--muted); flex-shrink: 0; margin-left: 8px; }
.dot.on { background: var(--ok); }
.dot.on.warn { background: #c98a2e; }
.dot.run { background: #d9b25a; }
.dot.skip { background: transparent; box-shadow: inset 0 0 0 1px var(--muted); }
.ch.act .dot { box-shadow: 0 0 0 1px rgba(255, 255, 255, .7); }
</style>
