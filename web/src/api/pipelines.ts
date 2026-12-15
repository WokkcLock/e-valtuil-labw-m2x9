import apiClient from './client'
import type { Glossary, GlossaryTerm, GlossaryTermInput, PipelineList } from '../types'

export const pipelinesApi = {
  list() { return apiClient.get<PipelineList>('/pipelines') },
  // 术语表按流水线分开；该流水线不用术语表时服务端回 400 glossary_not_supported
  glossary(novelId: string, pipeline: string) {
    return apiClient.get<Glossary>(`/novels/${novelId}/pipelines/${pipeline}/glossary`)
  },
  // 新增（不带 id）或修改（带 id）一条用户术语；只读流水线回 400 glossary_read_only
  upsertGlossary(novelId: string, pipeline: string, body: GlossaryTermInput) {
    return apiClient.put<GlossaryTerm>(`/novels/${novelId}/pipelines/${pipeline}/glossary`, body)
  },
  deleteGlossary(novelId: string, pipeline: string, termId: string) {
    return apiClient.delete<null>(`/novels/${novelId}/pipelines/${pipeline}/glossary/${termId}`)
  },
}