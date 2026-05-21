<template>
  <div class="library-page">
    <div class="library-header">
      <h1>My Library</h1>
      <FileUploader />
    </div>

    <div class="folder-tabs">
      <button
        class="folder-tab"
        :class="{ active: !library.currentFolderId }"
        @click="library.setFolder(null)"
      >All</button>
      <button
        v-for="folder in library.folders"
        :key="folder.id"
        class="folder-tab"
        :class="{ active: library.currentFolderId === folder.id}"
        @click="library.setFolder(folder.id)"
      >{{ folder.name }}</button>
    </div>

    <div v-if="library.loading" class="loading">Loading...</div>
    <div v-else-if="library.novels.length === 0" class="empty">
      No novels yet. Upload one to get started!
    </div>
    <div v-else class="novel-list">
      <BookCard
        v-for="novel in library.novels"
        :key="novel.id"
        :novel="novel"
        @open="openNovel"
        @download="downloadNovel"
        @delete="deleteNovel"
      />
    </div>
  </div>
</template>

<script setup lang="ts">
import { onMounted } from 'vue'
import { useRouter } from 'vue-router'
import { useLibraryStore } from '../stores/library'
import { novelsApi } from '../api/novels'
import FileUploader from '../components/FileUploader.vue'
import BookCard from '../components/BookCard.vue'

const library = useLibraryStore()
const router = useRouter()

function openNovel(novelId: string) {
  const novel = library.novels.find(n => n.id === novelId)
  router.push({ name: 'reader', params: { novelId }, query: { title: novel?.title } })
}

async function downloadNovel(novelId: string) {
  try {
    const res = await novelsApi.download(novelId)
    const url = URL.createObjectURL(res.data as Blob)
    const a = document.createElement('a')
    a.href = url
    a.download = ''
    a.click()
    URL.revokeObjectURL(url)
  } catch { alert('Download failed') }
}

async function deleteNovel(novelId: string) {
  if (!confirm('Delete this novel?')) return
  await library.deleteNovel(novelId)
}

onMounted(() => {
  library.fetchNovels()
  library.fetchFolders()
})
</script>

<style scoped>
.library-page {
  max-width: var(--max-content-width);
  margin: 0 auto;
  padding: 24px 16px;
}

.library-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 16px;
}

h1 { font-size: 24px; }

.folder-tabs {
  display: flex;
  gap: 8px;
  margin-bottom: 16px;
  overflow-x: auto;
  padding-bottom: 4px;
}

.folder-tab {
  background-color: var(--color-bg-secondary);
  color: var(--color-text);
  border: 1px solid var(--color-border);
  padding: 6px 14px;
  border-radius: 20px;
  font-size: 13px;
  white-space: nowrap;
}

.folder-tab.active {
  background-color: var(--color-primary);
  color: white;
  border-color: var(--color-primary);
}

.novel-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.loading, .empty {
  text-align: center;
  padding: 48px 16px;
  color: var(--color-text-secondary);
}
</style>
