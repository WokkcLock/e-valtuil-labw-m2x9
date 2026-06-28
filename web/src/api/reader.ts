import apiClient from './client'
import type { TocItem, ChapterTranslation, Progress } from '../types'

export const readerApi = {
  getToc(novelId: string) {
    return apiClient.get<{ items: TocItem[]; total: number }>(`/novels/${novelId}/toc`)
  },
  getChapterTranslation(chapterId: string) {
    return apiClient.get<ChapterTranslation>(`/translation/chapter/${chapterId}`)
  },
  getProgress(novelId: string) {
    return apiClient.get<Progress>(`/novels/${novelId}/progress`)
  },
  updateProgress(novelId: string, chapterIdx: number, scrollY: number) {
    return apiClient.put(`/novels/${novelId}/progress`, { section_idx: chapterIdx, scroll_y: scrollY })
  },
}
