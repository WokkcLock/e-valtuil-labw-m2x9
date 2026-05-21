import apiClient from './client'

export interface TocItem {
  idx: number
  title: string | null
  char_count: number
}

export interface Segment {
  id: string
  idx: number
  title: string | null
  source_text: string
  char_count: number
  total_segments: number
}

export interface Progress {
  novel_id: string
  chapter_or_page_idx: number
  offset_in_segment: number
  updated_at: number | null
}

export const readerApi = {
  getToc(novelId: string) {
    return apiClient.get<{ items: TocItem[]; total: number }>(`/novels/${novelId}/toc`)
  },

  getSegment(novelId: string, idx: number) {
    return apiClient.get<Segment>(`/novels/${novelId}/segments`, { params: { idx } })
  },

  getProgress(novelId: string) {
    return apiClient.get<Progress>(`/novels/${novelId}/progress`)
  },

  updateProgress(novelId: string, chapterIdx: number, offset: number) {
    return apiClient.put(`/novels/${novelId}/progress`, {
      chapter_or_page_idx: chapterIdx,
      offset_in_segment: offset,
    })
  },
}
