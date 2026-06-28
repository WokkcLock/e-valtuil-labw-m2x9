<template>
  <label class="uploader btn-primary">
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
.uploader { display: inline-block; cursor: pointer; }
</style>
