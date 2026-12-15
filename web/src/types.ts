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
// 流水线声明的一个 LLM 槽位（翻译 / 预分析 / 术语提取……），每个槽位装载一个 provider
export interface PipelineSlot { key: string; label: string; description: string }
export interface PipelineInfo {
  name: string; description: string
  // 是否包含可以单独运行的预分析阶段（能「训练」）
  supports_analysis: boolean
  // 旧后端没有 slots / configured：按「不限制」处理
  slots?: PipelineSlot[]
  // 所有槽位都装载了 provider 才为 true；没装好不能开始任务
  configured?: boolean
}
export interface PipelineList { active: string; items: PipelineInfo[] }

// ===== llm =====
export type LlmProviderKind = 'openai_chat' | 'openai_responses' | 'anthropic'
// 后端 [llm.api_types] 的开关：关闭的类型不能新建 / 装载，存量 provider 保留但 enabled=false
export interface LlmApiType { kind: LlmProviderKind; enabled: boolean }
export interface LlmModelConfig { extra_params?: Record<string, unknown>; [k: string]: unknown }
export interface LlmProviderBody {
  name: string; kind: LlmProviderKind; base_url: string
  // 编辑时留空 = 保持原来的 key
  api_key: string
  chat_path?: string | null; headers?: Record<string, string>
  timeout_seconds?: number | null; stream?: boolean | null
  default_model: string; default_temperature?: number | null
  models: Record<string, LlmModelConfig>
  rate_limit_per_min?: number | null; max_concurrency?: number | null
}
export interface LlmProviderBindingRef { pipeline_name: string; slot: string }
export interface LlmProvider extends Omit<LlmProviderBody, 'api_key'> {
  id: string
  enabled: boolean
  // 只给末 4 位
  api_key_masked: string
  // 默认模型在前，其余按名字排序
  model_options: string[]
  bindings: LlmProviderBindingRef[]
  created_at: number; updated_at: number
}
export interface LlmTestResult { ok: boolean; model: string; latency_ms: number | null; error: string | null }
export interface LlmBinding { pipeline_name: string; slot: string; provider_id: string | null; model: string | null }
export interface LlmBindingInput { slot: string; provider_id: string; model: string | null }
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
