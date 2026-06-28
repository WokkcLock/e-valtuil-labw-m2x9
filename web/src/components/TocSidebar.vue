<template>
  <aside class="toc-side">
    <div class="toc-title">{{ reader.title }}</div>
    <div
      v-for="item in reader.toc" :key="item.id"
      class="ch" :class="{ act: item.chapter_idx === reader.currentIdx }"
      @click="emit('select', item.chapter_idx)"
    >
      <span class="ch-name">{{ item.title || `第 ${item.chapter_idx + 1} 章` }}</span>
      <span class="dot" :class="{ on: isTranslated(item.translation_status) }"></span>
    </div>
  </aside>
</template>

<script setup lang="ts">
import { useReaderStore } from '../stores/reader'
const reader = useReaderStore()
const emit = defineEmits<{ select: [idx: number] }>()
function isTranslated(status: string) {
  // 后端常量：translated/译完；保守判断非空且非 pending
  return status && !['pending', 'none', ''].includes(status)
}
</script>

<style scoped>
.toc-side { width: 240px; background: var(--paper-deep); padding: 16px 12px; border-right: 1px solid var(--border);
  /* 钉在视口左侧：滚动正文时目录不动；目录过长时内部独立滚动 */
  position: sticky; top: 0; align-self: flex-start; height: 100vh; overflow-y: auto; }
.toc-title { font-size: 14px; font-weight: 600; color: var(--ink); margin-bottom: 12px; }
.ch { display: flex; justify-content: space-between; align-items: center; padding: 8px 10px; border-radius: 6px; cursor: pointer; font-size: 13px; color: var(--ink-soft); margin-bottom: 2px; }
.ch:hover { background: var(--paper-card); }
.ch.act { background: var(--accent); color: var(--paper); }
.ch-name { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.dot { width: 7px; height: 7px; border-radius: 50%; background: var(--muted); flex-shrink: 0; margin-left: 8px; }
.dot.on { background: var(--ok); }
</style>
