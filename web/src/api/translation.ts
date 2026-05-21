import apiClient from './client'

export interface TranslationResult {
  translated_text: string
  cache_hit: boolean
  provider: string
  model: string
}

export const translationApi = {
  instantTranslate(params: {
    novel_id: string
    chapter_or_page_id: string
    range_start: number
    range_end: number
    source_text: string
    direction?: string
    provider?: string
    api_mode?: string
    model?: string
  }) {
    return apiClient.post<TranslationResult>('/translation/instant', params)
  },
}
