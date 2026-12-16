// ===== auth =====
// is_admin：管理员能在设置页管理账户（字段缺失时视为非管理员）
export interface UserInfo { id: string; email: string; is_admin?: boolean }

// ===== admin（只有管理员能调）=====
export interface AdminUserItem { id: string; email: string; is_admin: boolean; created_at: number }
export interface AdminUserListResponse { items: AdminUserItem[] }

// ===== novels =====
interface NovelBase {
  id: string; title: string; author: string | null; format: string
  cover_path: string | null; filesize_bytes: number
  folder_id: string | null; created_at: number
}
export interface NovelItem extends NovelBase {
  // 正文（story）章节的翻译概况；插画章不计入，跳过的章节不算待翻译
  // 正文（story）章节总数
  chapter_total: number
  // 各流水线下的翻译概况：只有至少有一条译文的流水线才会出现（其中 chapter_translated 可能为 0）
  translations: PipelineChapterSummary[]
}
export interface PipelineChapterSummary {
  pipeline_name: string
  // 正文（story）章节总数；插画章不计入
  chapter_total: number
  // 已有译文的正文章节数
  chapter_translated: number
  // 仍待翻译的正文章节数
  chapter_pending: number
}
export interface NovelDetail extends NovelBase {
  source_filename: string; updated_at: number
  // 各流水线下的翻译概况，与列表项一致
  translations: PipelineChapterSummary[]
}
export interface FolderItem { id: string; name: string; created_at: number }

// ===== pipelines =====
// 流水线声明的一个 LLM 槽位（翻译 / 预分析 / 术语提取……），每个槽位装载一个 provider
export interface PipelineSlot { key: string; label: string; description: string }
export interface PipelineInfo {
  name: string; description: string
  // 可以单独运行动作（预分析、提取术语……）；mode 就传动作的 key
  actions: PipelineAction[]
  capabilities: PipelineCapabilities
  // 旧后端没有 slots / configured：按「不限制」处理；新后端没有槽位时为 null
  slots?: PipelineSlot[] | null
  // 所有槽位都装载了 provider 才为 true；没装好不能开始任务
  configured?: boolean
}
export interface PipelineAction { key: string; label: string; description: string }
export interface PipelineCapabilities {
  // 这条流水线用不用术语表
  glossary: boolean
  // 术语表能不能让用户改（bootstrap_qa 只读）
  glossary_editable: boolean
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
  default_model: string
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
// origin：pipeline（该流水线产出）/ user（用户自己加的）；流水线产出的术语 id 为空串
export interface GlossaryTerm { id: string; source: string; target: string; note: string | null; origin: 'user' | 'pipeline' }
// PUT 时回传 id 表示改那一条用户术语；不传是新增
export interface GlossaryTermInput { id?: string; source: string; target: string; note?: string }
export interface Glossary {
  novel_id: string; pipeline: string
  // 用户术语在前、流水线产出的在后
  terms: GlossaryTerm[]
  // false 时 PUT / DELETE 都会被服务端拒绝
  editable: boolean
}

// ===== reader =====
export interface TocItem {
  id: string; chapter_idx: number; title: string | null
  source_text_scalar_count: number; translation_status: string
  // 章节类型（story / illustration / meta …）：非 story 的章节不翻译，按「不需要翻译」显示
  chapter_kind: string
}
export interface TocResponse {
  // 这些状态来自哪条流水线（不传 pipeline 参数时是服务端选的那条）
  pipeline: string; items: TocItem[]; total: number
}
// 章节渲染文档：原文按块（标题 / 段落 / 分隔 / 插画）原位保留，译文按流水线的 span 落到块上
export type RenderBlockType = 'heading' | 'paragraph' | 'scene_break' | 'illustration'
export interface RenderBlock {
  idx: number
  type: RenderBlockType
  level: number | null
  quote_group: number | null
  // scene_break 的样式：blank / ornament
  style: string | null
  // illustration 的资源名（走 /novels/{id}/assets/{asset}）、像素尺寸、布局（full_page / block）
  asset: string | null; width: number | null; height: number | null; layout: string | null
  // 服务端已按白名单清洗的微标记 HTML（em / strong / ruby / sup）；空段落为 null
  source_html: string | null
  translation_html: string | null
  // n:m 的译文整体落在首块上，后面的源块被并入：看译文时不再单独渲染
  absorbed: boolean
}
export interface RenderFootnote { id: string; source_html: string; translation_html: string | null }
export interface RenderDoc {
  schema_version: number
  kind: string
  title: string | null
  translated_title: string | null
  // 本章有没有译文（没有时阅读器显示原文）
  translated: boolean
  blocks: RenderBlock[]
  footnotes: RenderFootnote[]
}
export interface ChapterTranslation {
  id: string; chapter_idx: number; title: string | null
  // 整章纯文本译文（兼容旧客户端）；阅读器用 doc
  translation_text: string; total_chapters: number
  translation_status: string
  // 产出这份译文的流水线
  pipeline_name: string
  chapter_kind: string
  // 旧后端不返回
  doc?: RenderDoc
}
export interface Progress {
  novel_id: string; section_idx: number; scroll_y: number; updated_at: number | null
}

// ===== tasks =====
export type TaskStatus = 'queued' | 'running' | 'done' | 'failed' | 'cancelled'
// 任务当前所处的阶段（只是 running 时的细分说明）：bootstrap 预分析 / glossary 提取术语 / translating 翻译；没有阶段为空串
export type TaskStage = 'bootstrap' | 'glossary' | 'translating' | ''
// translate：只译待翻译章节；retranslate：清空译文后整本重译；其余是流水线声明的动作 key（见 PipelineAction）
export type TaskMode = 'translate' | 'retranslate' | string
// unit：block（块与脚注）/ round（术语提取轮次）/ section（旧任务）
export interface TaskProgress { unit: string; done: number; total: number }
export interface TaskDetail {
  job_id: string; status: TaskStatus; novel_id: string; pipeline_name: string; mode: TaskMode; stage: string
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