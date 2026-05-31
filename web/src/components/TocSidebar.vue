<template>
  <aside class="toc-sidebar" :class="{ open: isOpen }">
    <div class="toc-header">
      <h3>Chapters</h3>
      <button class="btn-icon" @click="$emit('close')">✕</button>
    </div>
    <ul class="toc-list">
      <li
        v-for="item in toc"
        :key="item.chapter_idx"
        class="toc-item"
        :class="{ active: item.chapter_idx === currentIdx }"
        @click="$emit('select', item.chapter_idx)"
      >
        <span class="toc-idx">{{ item.chapter_idx + 1 }}</span>
        <span class="toc-title">{{ (showTranslation && item.translated_title) || item.title || `Chapter ${item.chapter_idx + 1}` }}</span>
      </li>
    </ul>
  </aside>
</template>

<script setup lang="ts">
import type { TocItem } from '../api/reader'

defineProps<{
  toc: TocItem[]
  currentIdx: number
  isOpen: boolean
  showTranslation: boolean
}>()

defineEmits<{ select: [idx: number]; close: [] }>()
</script>

<style scoped>
.toc-sidebar {
  position: fixed;
  top: var(--header-height);
  left: 0;
  bottom: 0;
  width: var(--sidebar-width);
  background-color: var(--color-bg-secondary);
  border-right: 1px solid var(--color-border);
  transform: translateX(-100%);
  transition: transform 0.3s;
  z-index: 50;
  overflow-y: auto;
}

.toc-sidebar.open { transform: translateX(0); }

.toc-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 16px;
  border-bottom: 1px solid var(--color-border);
}

.toc-header h3 { font-size: 16px; }
.btn-icon { background: none; font-size: 18px; color: var(--color-text); }

.toc-list { list-style: none; padding: 8px 0; }
.toc-item {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 10px 16px;
  cursor: pointer;
  font-size: 14px;
  transition: background-color 0.2s;
}

.toc-item:hover { background-color: var(--color-border); }
.toc-item.active { background-color: var(--color-primary); color: white; }
.toc-idx { width: 28px; text-align: right; color: var(--color-text-secondary); font-size: 12px; }
.toc-item.active .toc-idx { color: rgba(255,255,255,0.7); }
.toc-title { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

@media (min-width: 1024px) {
  .toc-sidebar { transform: translateX(0); position: sticky; top: var(--header-height); height: calc(100vh - var(--header-height)); }
}
</style>
