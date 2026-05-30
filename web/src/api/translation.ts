import apiClient from './client'

// --- Types ---

export interface SectionInfo {
  id: string
  chapter_index: number
  source_text_scalar_count: number
  translation_status: 'ready' | 'translating' | 'none'
}

export interface SectionsResponse {
  chapter_id: string
  sections: SectionInfo[]
}

export interface SectionStatusItem {
  id: string
  status: 'ready' | 'translating' | 'none'
  translated_text?: string
}

export interface SectionsStatusResponse {
  sections: SectionStatusItem[]
}

export interface ChapterTranslationResponse {
  translated_title: string | null
  translated_text: string
  sections: { id: string; translated_text: string }[]
}

export interface StaleSectionItem {
  section_id: string
  chapter_id: string
  chapter_index: number
  glossary_version: number
}

export interface StaleSectionsResponse {
  current_glossary_version: number
  stale_sections: StaleSectionItem[]
}

export interface RetranslateResponse {
  affected_section_ids: string[]
  job_id: string
}

export interface JobStatusResponse {
  job_id: string
  status: string
  progress: number
  error: string | null
  created_at: number
  updated_at: number
}

export interface NovelLanguageResponse {
  novel_id: string
  source_language: string | null
}

// --- API Methods ---

export const translationApi = {
  getSections(novelId: string, chapterId: string) {
    return apiClient.get<SectionsResponse>(
      `/novels/${novelId}/chapters/${chapterId}/sections`,
    )
  },

  batchSectionsStatus(sectionIds: string[]) {
    return apiClient.post<SectionsStatusResponse>(
      '/translation/sections/status',
      { section_ids: sectionIds },
    )
  },

  getChapterTranslation(chapterId: string) {
    return apiClient.get<ChapterTranslationResponse>(
      `/translation/chapter/${chapterId}`,
    )
  },

  getStaleSections(novelId: string) {
    return apiClient.get<StaleSectionsResponse>(
      '/translation/stale-sections',
      { params: { novel_id: novelId } },
    )
  },

  retranslate(params: {
    novel_id: string
    section_ids?: string[]
    chapter_id?: string
    model?: string
  }) {
    return apiClient.post<RetranslateResponse>(
      '/translation/retranslate',
      params,
    )
  },

  getJobStatus(jobId: string) {
    return apiClient.get<JobStatusResponse>(
      `/translation/jobs/${jobId}`,
    )
  },

  // --- Novel Language ---
  getNovelLanguage(novelId: string) {
    return apiClient.get<NovelLanguageResponse>(`/novels/${novelId}/language`)
  },

  updateNovelLanguage(novelId: string, sourceLanguage: string) {
    return apiClient.put<NovelLanguageResponse>(`/novels/${novelId}/language`, {
      source_language: sourceLanguage,
    })
  },

  detectNovelLanguage(novelId: string) {
    return apiClient.post<NovelLanguageResponse>(`/novels/${novelId}/detect-language`)
  },
}
