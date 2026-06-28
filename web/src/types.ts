// ===== auth =====
export interface UserInfo { id: string; email: string }

// ===== novels =====
export interface NovelItem {
  id: string; title: string; author: string | null; format: string
  cover_path: string | null; filesize_bytes: number
  folder_id: string | null; created_at: number
}
export interface NovelDetail extends NovelItem {
  source_filename: string; updated_at: number
}
export interface FolderItem { id: string; name: string; created_at: number }

// ===== reader =====
export interface TocItem {
  id: string; chapter_idx: number; title: string | null
  source_text_scalar_count: number; translation_status: string
}
export interface ChapterTranslation {
  id: string; chapter_idx: number; title: string | null
  translation_text: string; total_chapters: number
}
export interface Progress {
  novel_id: string; section_idx: number; scroll_y: number; updated_at: number | null
}

// ===== tasks =====
export type TaskStatus = 'queued' | 'running' | 'bootstrap' | 'translating' | 'done' | 'failed' | 'cancelled'
export interface TaskDetail {
  job_id: string; status: TaskStatus; novel_id: string
  progress: { sections: { total: number; translated: number } }
}
export interface TaskListItem {
  job_id: string; novel_id: string; status: TaskStatus; created_at: number
}
export interface TaskList { page: number; per_page: number; total: number; items: TaskListItem[] }
