import apiClient from './client'

export interface TocItem {
  chapter_idx: number
  title: string | null
  translated_title: string | null
  source_text_scalar_count: number
}

export interface Chapter {
  id: string
  chapter_idx: number
  title: string | null
  translated_title: string | null
  source_text: string
  source_text_scalar_count: number
  total_chapters: number
}

export interface Progress {
  novel_id: string
  section_idx: number
  scroll_y: number
  updated_at: number | null
}

export const readerApi = {
  getToc(novelId: string) {
    return apiClient.get<{ items: TocItem[]; total: number }>(`/novels/${novelId}/toc`)
  },

  getChapter(novelId: string, novelIndex: number) {
    return apiClient.get<Chapter>(`/novels/${novelId}/chapters`, { params: { chapter_idx: novelIndex } })
  },

  getProgress(novelId: string) {
    return apiClient.get<Progress>(`/novels/${novelId}/progress`)
  },

  updateProgress(novelId: string, chapterIndex: number, scrollY: number) {
    return apiClient.put(`/novels/${novelId}/progress`, {
      section_idx: chapterIndex,
      scroll_y: scrollY,
    })
  },
}
