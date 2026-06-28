import apiClient from './client'
import type { NovelDetail, NovelItem, FolderItem } from '../types'

export const novelsApi = {
  list(folderId: string | null, page = 1, perPage = 20) {
    const params: Record<string, number | string> = { page, per_page: perPage }
    if (folderId) params.folder_id = folderId
    return apiClient.get<{ novels: NovelItem[]; total: number }>('/novels', { params })
  },
  get(id: string) { return apiClient.get<NovelDetail>(`/novels/${id}`) },
  upload(file: File) {
    const fd = new FormData(); fd.append('file', file)
    return apiClient.post<{ novel_id: string }>('/novels/upload', fd)
  },
  remove(id: string) { return apiClient.delete(`/novels/${id}`) },
  download(id: string) { return apiClient.get(`/novels/${id}/download`, { responseType: 'blob' }) },
  coverUrl(id: string) { return `/api/v1/novels/${id}/cover` },
  moveToFolder(id: string, folderId: string | null) {
    return apiClient.patch(`/novels/${id}/folder`, { folder_id: folderId })
  },
  listFolders() { return apiClient.get<FolderItem[]>('/folders') },
  createFolder(name: string) { return apiClient.post<FolderItem>('/folders', { name }) },
  deleteFolder(id: string) { return apiClient.delete(`/folders/${id}`) },
}
