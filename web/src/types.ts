// ===== auth =====
export interface UserInfo { id: string; email: string }

// ===== novels =====
interface NovelBase {
  id: string; title: string; author: string | null; format: string
  cover_path: string | null; filesize_bytes: number
  folder_id: string | null; created_at: number
}
export interface NovelItem extends NovelBase {
  // 正文（story）章节的翻译概况；插画章不计入，跳过的章节不算待翻译
  chapter_total: number; chapter_translated: number; chapter_pending: number
}
export interface NovelDetail extends NovelBase {
  source_filename: string; updated_at: number
}
export interface FolderItem { id: string; name: string; created_at: number }

// ===== pipelines =====
export interface PipelineInfo {
  name: string; description: string
  // 是否包含可以单独运行的预分析阶段（能「训练」）
  supports_analysis: boolean
}
export interface PipelineList { active: string; items: PipelineInfo[] }
// origin：pipeline（该流水线预分析得到）/ user / manual
export interface GlossaryTerm { source: string; target: string; note: string; origin: string; term_type: string | null }
export interface Glossary {
  novel_id: string; pipeline: string
  terms: GlossaryTerm[]; user_terms: GlossaryTerm[]
}

// ===== reader =====
export interface TocItem {
  id: string; chapter_idx: number; title: string | null
  source_text_scalar_count: number; translation_status: string
}
export interface ChapterTranslation {
  id: string; chapter_idx: number; title: string | null
  translation_text: string; total_chapters: number
  translation_status: string
  // 产出这份译文的流水线；老数据没有译文 IR 时为 null
  pipeline_name: string | null
}
export interface Progress {
  novel_id: string; section_idx: number; scroll_y: number; updated_at: number | null
}

// ===== tasks =====
export type TaskStatus = 'queued' | 'running' | 'bootstrap' | 'translating' | 'done' | 'failed' | 'cancelled'
// translate：只译待翻译章节；analyze：只跑预分析（训练）；retranslate：清空译文后整本重译
export type TaskMode = 'translate' | 'analyze' | 'retranslate'
// unit：block（块与脚注）/ round（术语提取轮次）/ section（旧任务）
export interface TaskProgress { unit: string; done: number; total: number }
export interface TaskDetail {
  job_id: string; status: TaskStatus; novel_id: string; pipeline_name: string; mode: TaskMode
  created_at: number; updated_at: number
  progress: TaskProgress
}
export interface TaskListItem extends TaskDetail {
  novel_title: string | null
}
export interface TaskList { page: number; per_page: number; total: number; items: TaskListItem[] }
export interface StartTaskResult {
  job_id: string; status: TaskStatus; pipeline_name: string; mode: TaskMode
  // true：返回的是已有的活跃任务，没有新建
  reused: boolean
}
