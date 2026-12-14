import apiClient from './client'
import type { Glossary, PipelineList } from '../types'

export const pipelinesApi = {
  list() { return apiClient.get<PipelineList>('/pipelines') },
  // 不传 pipeline 时由服务端用默认流水线
  glossary(novelId: string, pipeline?: string) {
    return apiClient.get<Glossary>(`/novels/${novelId}/glossary`, pipeline ? { params: { pipeline } } : undefined)
  },
}
