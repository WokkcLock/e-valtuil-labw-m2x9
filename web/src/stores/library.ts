import { defineStore } from 'pinia'
import { ref } from 'vue'
import { novelsApi, type NovelItem, type FolderItem } from '../api/novels'

export const useLibraryStore = defineStore('library', () => {
  const novels = ref<NovelItem[]>([])
  const folders = ref<FolderItem[]>([])
  const currentFolderId = ref<string | null>(null)
  const total = ref(0)
  const loading = ref(false)

  async function fetchNovels(page = 1) {
    loading.value = true
    try {
      const res = await novelsApi.list(currentFolderId.value ?? undefined, page)
      novels.value = res.data.novels
      total.value = res.data.total
    } finally {
      loading.value = false
    }
  }

  async function fetchFolders() {
    const res = await novelsApi.listFolders()
    folders.value = res.data
  }

  async function uploadFile(file: File) {
    await novelsApi.upload(file)
    await fetchNovels()
  }

  async function deleteNovel(novelId: string) {
    await novelsApi.delete(novelId)
    await fetchNovels()
  }

  function setFolder(folderId: string | null) {
    currentFolderId.value = folderId
    fetchNovels()
  }

  return {
    novels, folders, currentFolderId, total, loading,
    fetchNovels, fetchFolders, uploadFile, deleteNovel, setFolder,
  }
})
