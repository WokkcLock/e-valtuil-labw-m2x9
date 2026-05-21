<template>
  <div class="uploader">
    <input
      ref="fileInput"
      type="file"
      accept=".epub,.pdf"
      style="display: none"
      @change="handleFileSelect"
    />
    <button class="btn-primary" @click="fileInput?.click()" :disabled="uploading">
      {{ uploading ? 'Uploading...' : 'Upload' }}
    </button>
    <p v-if="uploadProgress" class="progress-text">{{ uploadProgress }}</p>
  </div>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useLibraryStore } from '../stores/library'

const library = useLibraryStore()
const fileInput = ref<HTMLInputElement | null>(null)
const uploading = ref(false)
const uploadProgress = ref('')

async function handleFileSelect(event: Event) {
  const target = event.target as HTMLInputElement
  const file = target.files?.[0]
  if (!file) return

  uploading.value = true
  uploadProgress.value = `Uploading ${file.name}...`
  try {
    await library.uploadFile(file)
    uploadProgress.value = `${file.name} uploaded successfully!`
    setTimeout(() => { uploadProgress.value = '' }, 3000)
  } catch (e: any) {
    uploadProgress.value = `Upload failed: ${e.message}`
  } finally {
    uploading.value = false
    if (fileInput.value) fileInput.value.value = ''
  }
}
</script>

<style scoped>
.progress-text {
  margin-top: 4px;
  font-size: 12px;
  color: var(--color-text-secondary);
}
</style>
