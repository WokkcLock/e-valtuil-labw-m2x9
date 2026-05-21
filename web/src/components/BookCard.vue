<template>
  <div class="book-card" @click="$emit('open', novel.id)">
    <div class="book-cover">
      <img
        v-if="novel.cover_path"
        :src="`/api/v1/novels/${novel.id}/cover`"
        :alt="novel.title"
      />
      <div v-else class="book-cover-placeholder">
        <span>{{ novel.format.toUpperCase() }}</span>
      </div>
    </div>
    <div class="book-info">
      <h3 class="book-title">{{ novel.title }}</h3>
      <p v-if="novel.author" class="book-author">{{ novel.author }}</p>
      <div class="book-actions">
        <button
          class="btn-secondary btn-sm"
          @click.stop="$emit('download', novel.id)"
        >Download</button>
        <button
          class="btn-danger btn-sm"
          @click.stop="handleDelete"
        >Delete</button>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import type { NovelItem } from '../api/novels'

const props = defineProps<{ novel: NovelItem }>()
const emit = defineEmits<{
  open: [id: string]
  download: [id: string]
  delete: [id: string]
}>()

function handleDelete() {
  if (confirm('Are you sure you want to delete this novel?')) {
    emit('delete', props.novel.id)
  }
}
</script>

<style scoped>
.book-card {
  display: flex;
  gap: 12px;
  padding: 12px;
  background-color: var(--color-bg-secondary);
  border-radius: 8px;
  border: 1px solid var(--color-border);
  cursor: pointer;
  transition: box-shadow 0.2s;
}

.book-card:hover {
  box-shadow: 0 2px 8px rgba(0,0,0,0.1);
}

.book-cover {
  width: 60px;
  height: 80px;
  flex-shrink: 0;
  border-radius: 4px;
  overflow: hidden;
}

.book-cover img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.book-cover-placeholder {
  width: 100%;
  height: 100%;
  display: flex;
  align-items: center;
  justify-content: center;
  background-color: var(--color-border);
  font-size: 11px;
  font-weight: 600;
  color: var(--color-text-secondary);
}

.book-info { flex: 1; min-width: 0; }
.book-title { font-size: 15px; font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.book-author { font-size: 13px; color: var(--color-text-secondary); margin-top: 2px; }
.book-actions { margin-top: 8px; display: flex; gap: 8px; }
</style>
