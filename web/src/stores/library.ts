import { defineStore } from 'pinia'
import { ref } from 'vue'
import { novelsApi } from '../api/novels'
import type { NovelItem, FolderItem } from '../types'

export const useLibraryStore = defineStore('library', () => {
  const novels = ref<NovelItem[]>([])
  const total = ref(0)
  const folders = ref<FolderItem[]>([])
  const currentFolder = ref<string | null>(null) // null = 全部
  const loading = ref(false)

  async function loadFolders() { folders.value = (await novelsApi.listFolders()).data }

  async function loadNovels() {
    loading.value = true
    try {
      const res = await novelsApi.list(currentFolder.value)
      novels.value = res.data.novels
      total.value = res.data.total
    } finally { loading.value = false }
  }

  function selectFolder(id: string | null) { currentFolder.value = id }

  async function createFolder(name: string) {
    await novelsApi.createFolder(name)
    await loadFolders()
  }

  async function deleteFolder(id: string) {
    await novelsApi.deleteFolder(id)
    if (currentFolder.value === id) currentFolder.value = null
    await loadFolders()
  }

  async function upload(file: File) {
    await novelsApi.upload(file)
    await loadNovels()
  }

  async function removeNovel(id: string) {
    await novelsApi.remove(id)
    await loadNovels()
  }

  async function init() { await Promise.all([loadFolders(), loadNovels()]) }

  return { novels, total, folders, currentFolder, loading,
    init, loadNovels, loadFolders, selectFolder, createFolder, deleteFolder, upload, removeNovel }
})
