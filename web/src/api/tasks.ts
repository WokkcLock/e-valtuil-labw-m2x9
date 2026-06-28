import apiClient from './client'
import type { TaskDetail, TaskList } from '../types'

export const tasksApi = {
  create(novelId: string) {
    return apiClient.post<{ job_id: string; status: string }>('/tasks', { novel_id: novelId })
  },
  detail(id: string) { return apiClient.get<TaskDetail>(`/tasks/${id}`) },
  list(page = 1, perPage = 50, novelId?: string) {
    const params: Record<string, number | string> = { page, per_page: perPage }
    if (novelId) params.novel_id = novelId
    return apiClient.get<TaskList>('/tasks/page', { params })
  },
  cancel(id: string) { return apiClient.post(`/tasks/${id}/cancel`) },
  remove(id: string) { return apiClient.delete(`/tasks/${id}`) },
}
