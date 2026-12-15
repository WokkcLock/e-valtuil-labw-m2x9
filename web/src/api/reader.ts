import apiClient from './client'
import type { TocResponse, ChapterTranslation, Progress } from '../types'

export const readerApi = {
  // 不传 pipeline 时服务端用这本书的主流水线，响应里的 pipeline 说明实际用的是哪条
  getToc(novelId: string, pipeline?: string) {
    return apiClient.get<TocResponse>(`/novels/${novelId}/toc`, pipeline ? { params: { pipeline } } : undefined)
  },
  getChapterTranslation(chapterId: string, pipeline?: string) {
    return apiClient.get<ChapterTranslation>(`/translation/chapter/${chapterId}`, pipeline ? { params: { pipeline } } : undefined)
  },
  getProgress(novelId: string) {
    return apiClient.get<Progress>(`/novels/${novelId}/progress`)
  },
  updateProgress(novelId: string, chapterIdx: number, scrollY: number) {
    return apiClient.put(`/novels/${novelId}/progress`, { section_idx: chapterIdx, scroll_y: scrollY })
  },
}