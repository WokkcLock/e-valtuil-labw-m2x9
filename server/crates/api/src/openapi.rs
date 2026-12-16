//! OpenAPI 3.0 文档聚合。
//!
//! 通过 utoipa 的 `#[derive(OpenApi)]` 把所有 handler 的 `#[utoipa::path]` 注解
//! 和各模块的 `ToSchema` 类型汇总成一份 OpenAPI spec，供 `/api-docs` 下的 Scalar UI 渲染。
//!
//! 路径前缀 `/api/v1/...` 与 `app.rs` 的 `nest("/api/v1", ...)` 对齐，
//! 因此注解中 path 写的是完整路径，方便 Scalar 中直接 "Try it out"。

use utoipa::OpenApi;

#[derive(OpenApi)]
#[openapi(
    // 41 个 handler：auth(6) + admin(3) + novel(11) + pipeline(4) + llm(8) + reader(4) + task_man(5)
    paths(
        // auth
        crate::auth::handlers::register_send_code,
        crate::auth::handlers::register,
        crate::auth::handlers::login,
        crate::auth::handlers::logout,
        crate::auth::handlers::get_session_info,
        crate::auth::handlers::get_public_config,
        // admin
        crate::admin::handlers::list_users,
        crate::admin::handlers::create_user,
        crate::admin::handlers::reset_password,
        // novel
        crate::novel::handlers::upload_novel,
        crate::novel::handlers::list_novels,
        crate::novel::handlers::get_novel,
        crate::novel::handlers::delete_novel,
        crate::novel::handlers::download_novel,
        crate::novel::handlers::get_cover,
        crate::novel::handlers::get_novel_asset,
        crate::novel::handlers::move_to_folder,
        crate::novel::handlers::create_folder,
        crate::novel::handlers::list_folders,
        crate::novel::handlers::delete_folder,
        // pipeline
        crate::pipeline::handlers::list_pipelines,
        crate::pipeline::handlers::get_glossary,
        crate::pipeline::handlers::put_glossary_term,
        crate::pipeline::handlers::delete_glossary_term,
        // llm（设置页：provider / 装载）
        crate::llm::handlers::list_api_types,
        crate::llm::handlers::list_providers,
        crate::llm::handlers::create_provider,
        crate::llm::handlers::update_provider,
        crate::llm::handlers::delete_provider,
        crate::llm::handlers::test_provider,
        crate::llm::handlers::list_bindings,
        crate::llm::handlers::put_bindings,
        // reader
        crate::reader::handlers::get_toc,
        crate::reader::handlers::get_chapter_translation,
        crate::reader::handlers::get_progress,
        crate::reader::handlers::update_progress,
        // task_man
        crate::task_man::handlers::start,
        crate::task_man::handlers::detail,
        crate::task_man::handlers::task_page_list,
        crate::task_man::handlers::cancel,
        crate::task_man::handlers::delete,
    ),
    components(schemas(
        // auth
        crate::auth::models::RegisterSendCodeRequest,
        crate::auth::models::RegisterRequest,
        crate::auth::models::LoginRequest,
        crate::auth::models::UserInfo,
        crate::auth::models::LoginResponse,
        crate::auth::models::SessionResponse,
        // admin
        crate::admin::models::AdminUserItem,
        crate::admin::models::AdminUserListResponse,
        crate::admin::models::CreateUserBody,
        crate::admin::models::ResetPasswordBody,
        // novel
        crate::novel::handlers::CreateFolderRequest,
        crate::novel::models::NovelListItem,
        crate::novel::models::NovelListResponse,
        crate::novel::models::NovelDetail,
        crate::novel::models::PipelineChapterSummary,
        crate::novel::models::MoveToFolderRequest,
        // pipeline
        crate::pipeline::models::PipelineItem,
        crate::pipeline::models::PipelineAction,
        crate::pipeline::models::PipelineCapabilities,
        crate::pipeline::models::PipelineSlot,
        crate::pipeline::models::PipelineListResponse,
        crate::pipeline::models::GlossaryTerm,
        crate::pipeline::models::GlossaryTermInput,
        crate::pipeline::models::GlossaryResponse,
        // llm
        crate::llm::models::ProviderBody,
        crate::llm::models::ProviderBindingRef,
        crate::llm::models::ProviderItem,
        crate::llm::models::ProviderListResponse,
        crate::llm::models::ApiTypeItem,
        crate::llm::models::ApiTypeListResponse,
        crate::llm::models::TestResponse,
        crate::llm::models::BindingItem,
        crate::llm::models::BindingListResponse,
        crate::llm::models::BindingInput,
        crate::llm::models::PutBindingsBody,
        // reader
        crate::reader::models::TocItem,
        crate::reader::models::TocResponse,
        crate::reader::models::ChapterResponse,
        crate::reader::models::ProgressResponse,
        crate::reader::models::UpdateProgressRequest,
        // task_man
        crate::task_man::models::StartBody,
        crate::task_man::models::StartResponse,
        crate::task_man::models::TaskProgress,
        crate::task_man::models::TaskDetail,
        crate::task_man::models::TaskListItem,
        crate::task_man::models::TaskListResponse,
    )),
    tags(
        (name = "认证", description = "注册/登录/登出/session/公开配置"),
        (name = "账户管理", description = "管理员列出 / 新建账户、重置密码"),
        (name = "小说管理", description = "上传/列表/详情/删除/下载/封面/文件夹"),
        (name = "流水线", description = "可用的翻译流水线与术语表（预分析结果）"),
        (name = "LLM 配置", description = "用户自己的 LLM provider、连通性测试与流水线装载"),
        (name = "阅读", description = "目录/章节正文/阅读进度"),
        (name = "任务管理", description = "翻译任务的创建（翻译/训练/重译）/详情/列表/取消/删除"),
    ),
    // 全局声明 session cookie 鉴权（具体接口在注解里用 security(("session" = [])) 标注）
    modifiers(&SessionSecurity),
)]
pub struct ApiDoc;

/// 给所有标记了 `security(("session" = []))` 的接口注入统一的安全方案定义。
///
/// utoipa 要求 security scheme 必须在 components.security_schemes 中声明，
/// 否则生成的 spec 中 security 引用的会是未定义的 scheme。这里统一加一个
/// `session` apiKey（in cookie）方案，匹配后端 `session` cookie 鉴权。
pub struct SessionSecurity;

impl utoipa::Modify for SessionSecurity {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        if let Some(components) = openapi.components.as_mut() {
            components
                .security_schemes
                .insert("session".to_string(), utoipa::openapi::security::SecurityScheme::ApiKey(
                    utoipa::openapi::security::ApiKey::Cookie(
                        utoipa::openapi::security::ApiKeyValue::new("session"),
                    ),
                ));
        }
    }
}
