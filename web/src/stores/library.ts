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
  let listSeq = 0

  async function loadFolders() { folders.value = (await novelsApi.listFolders()).data }

  // 书架已经在屏时后台刷新（任务结束后更新「译了几章」）不转圈：`silent` 为 true 时不碰 loading
  async function loadNovels(silent = false) {
    const seq = ++listSeq
    if (!silent) loading.value = true
    try {
      const res = await novelsApi.list(currentFolder.value)
      // 切了文件夹之后，旧文件夹的迟到结果不覆盖新列表
      if (seq !== listSeq) return
      novels.value = res.data.novels
      total.value = res.data.total
    } finally {
      if (seq === listSeq) loading.value = false
    }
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
