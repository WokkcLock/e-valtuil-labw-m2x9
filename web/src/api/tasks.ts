import apiClient from './client'
import type { StartTaskResult, TaskDetail, TaskList, TaskMode } from '../types'

export interface StartTaskBody {
  novel_id: string
  // 不传时由服务端用默认流水线
  pipeline_name?: string
  // 不传时为普通翻译
  mode?: TaskMode
}

export const tasksApi = {
  create(body: StartTaskBody) {
    return apiClient.post<StartTaskResult>('/tasks', body)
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
