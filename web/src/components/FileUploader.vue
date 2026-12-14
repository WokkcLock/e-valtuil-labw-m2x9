<template>
  <label class="uploader btn-primary" :class="{ disabled: uploading }">
    {{ uploading ? '上传中…' : '＋ 上传 EPUB' }}
    <input type="file" accept=".epub" hidden @change="onChange" :disabled="uploading" />
  </label>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useLibraryStore } from '../stores/library'

const library = useLibraryStore()
const uploading = ref(false)

async function onChange(e: Event) {
  const file = (e.target as HTMLInputElement).files?.[0]
  if (!file) return
  uploading.value = true
  try { await library.upload(file) } finally {
    uploading.value = false
    ;(e.target as HTMLInputElement).value = ''
  }
}
</script>

<style scoped>
/* 全局的按钮样式只写在 button 上，这里是个 label，照着补一遍，和旁边两个按钮一样高 */
.uploader { display: inline-block; cursor: pointer; padding: 8px 16px; font-size: 14px; font-weight: 500;
  border-radius: 6px; transition: all 0.15s; }
.uploader.disabled { opacity: 0.5; cursor: not-allowed; }
</style>
