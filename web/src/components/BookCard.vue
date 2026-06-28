<template>
  <div class="book-card">
    <div class="cover" @click="onOpen">
      <img v-if="novel.cover_path" :src="coverSrc" alt="cover" />
      <span v-else class="cover-fallback">{{ novel.title.slice(0, 4) }}</span>
    </div>
    <div class="title" :title="novel.title">{{ novel.title }}</div>
    <div class="author">{{ novel.author || '未知作者' }}</div>
    <span class="badge" :class="badge.cls">{{ badge.text }}</span>
    <div v-if="state === 'translating'" class="prog">
      <div :style="{ width: pct + '%' }"></div>
    </div>
    <div class="actions">
      <button v-if="state === 'none' || state === 'failed'" class="btn-primary sm" @click="emit('translate', novel.id)">
        {{ state === 'failed' ? '重试翻译' : '开始翻译' }}
      </button>
      <button v-if="state === 'done'" class="btn-primary sm" @click="onOpen">打开阅读</button>
      <button class="btn-ghost sm" @click="emit('remove', novel.id)">删除</button>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { novelsApi } from '../api/novels'
import { deriveBookState, badgeFor } from '../composables/useTranslationStatus'
import type { NovelItem, TaskStatus } from '../types'

const props = defineProps<{
  novel: NovelItem
  taskStatus?: TaskStatus
  progress?: { translated: number; total: number }
}>()
const emit = defineEmits<{ translate: [id: string]; remove: [id: string]; open: [id: string] }>()

const coverSrc = computed(() => novelsApi.coverUrl(props.novel.id))
const state = computed(() => deriveBookState(props.taskStatus, props.progress))
const badge = computed(() => badgeFor(state.value, props.progress))
const pct = computed(() => props.progress && props.progress.total > 0
  ? Math.round((props.progress.translated / props.progress.total) * 100) : 0)

function onOpen() {
  if (state.value === 'done') emit('open', props.novel.id)
}
</script>

<style scoped>
.book-card { background: var(--paper-card); border: 1px solid var(--border); border-radius: 10px;
  padding: 14px; display: flex; flex-direction: column; gap: 6px; }
.cover { height: 160px; background: var(--paper-deep); border-radius: 6px; cursor: pointer;
  display: flex; align-items: center; justify-content: center; overflow: hidden; }
.cover img { width: 100%; height: 100%; object-fit: cover; }
.cover-fallback { font-size: 18px; color: var(--ink-soft); }
.title { font-size: 14px; font-weight: 600; color: var(--ink); line-height: 1.3;
  display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
.author { font-size: 12px; color: var(--ink-soft); }
.badge { align-self: flex-start; font-size: 11px; padding: 2px 8px; border-radius: 4px; }
.b-done { background: #d9e7d0; color: var(--ok); }
.b-run { background: #f0e0c0; color: var(--warn); }
.b-none { background: var(--paper-deep); color: var(--muted); }
.b-fail { background: #f0d4d4; color: var(--danger); }
.prog { height: 3px; background: var(--paper-deep); border-radius: 2px; overflow: hidden; }
.prog > div { height: 100%; background: var(--accent); transition: width .3s; }
.actions { display: flex; gap: 6px; margin-top: 4px; }
.sm { font-size: 12px; padding: 5px 10px; flex: 1; }
</style>
