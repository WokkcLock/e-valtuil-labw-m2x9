import apiClient from './client'

export interface NovelItem {
  id: string
  title: string
  author: string | null
  format: string
  cover_path: string | null
  filesize_bytes: number
  folder_id: string | null
  created_at: number
}

export interface FolderItem {
  id: string
  name: string
  created_at: number
}

export const novelsApi = {
  list(folderId?: string, page = 1, perPage = 20) {
    const params: Record<string, string | number> = { page, per_page: perPage }
    if (folderId) params.folder_id = folderId
    return apiClient.get<{ novels: NovelItem[]; total: number }>('/novels', { params })
  },

  get(novelId: string) {
    return apiClient.get(`/novels/${novelId}`)
  },

  upload(file: File) {
    const formData = new FormData()
    formData.append('file', file)
    return apiClient.post('/novels/upload', formData, {
      headers: { 'Content-Type': 'multipart/form-data' },
    })
  },

  delete(novelId: string) {
    return apiClient.delete(`/novels/${novelId}`)
  },

  download(novelId: string) {
    return apiClient.get(`/novels/${novelId}/download`, { responseType: 'blob' })
  },

  coverUrl(novelId: string) {
    return `/api/v1/novels/${novelId}/cover`
  },

  moveToFolder(novelId: string, folderId: string | null) {
    return apiClient.patch(`/novels/${novelId}/folder`, { folder_id: folderId })
  },

  createFolder(name: string) {
    return apiClient.post('/folders', { name })
  },

  listFolders() {
    return apiClient.get<FolderItem[]>('/folders')
  },

  deleteFolder(folderId: string) {
    return apiClient.delete(`/folders/${folderId}`)
  },
}
