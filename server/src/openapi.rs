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
    // 25 个 handler：auth(6) + novel(10) + reader(4) + task_man(5)
    paths(
        // auth
        crate::modules::auth::handlers::register_send_code,
        crate::modules::auth::handlers::register,
        crate::modules::auth::handlers::login,
        crate::modules::auth::handlers::logout,
        crate::modules::auth::handlers::get_session_info,
        crate::modules::auth::handlers::get_public_config,
        // novel
        crate::modules::novel::handlers::upload_novel,
        crate::modules::novel::handlers::list_novels,
        crate::modules::novel::handlers::get_novel,
        crate::modules::novel::handlers::delete_novel,
        crate::modules::novel::handlers::download_novel,
        crate::modules::novel::handlers::get_cover,
        crate::modules::novel::handlers::move_to_folder,
        crate::modules::novel::handlers::create_folder,
        crate::modules::novel::handlers::list_folders,
        crate::modules::novel::handlers::delete_folder,
        // reader
        crate::modules::reader::handlers::get_toc,
        crate::modules::reader::handlers::get_chapter_translation,
        crate::modules::reader::handlers::get_progress,
        crate::modules::reader::handlers::update_progress,
        // task_man
        crate::modules::task_man::handlers::start,
        crate::modules::task_man::handlers::detail,
        crate::modules::task_man::handlers::task_page_list,
        crate::modules::task_man::handlers::cancel,
        crate::modules::task_man::handlers::delete,
    ),
    components(schemas(
        // auth
        crate::modules::auth::models::RegisterSendCodeRequest,
        crate::modules::auth::models::RegisterRequest,
        crate::modules::auth::models::LoginRequest,
        crate::modules::auth::models::UserInfo,
        crate::modules::auth::models::LoginResponse,
        crate::modules::auth::models::SessionResponse,
        // novel
        crate::modules::novel::handlers::CreateFolderRequest,
        crate::modules::novel::models::NovelListItem,
        crate::modules::novel::models::NovelListResponse,
        crate::modules::novel::models::NovelDetail,
        crate::modules::novel::models::MoveToFolderRequest,
        // reader
        crate::modules::reader::models::TocItem,
        crate::modules::reader::models::TocResponse,
        crate::modules::reader::models::ChapterResponse,
        crate::modules::reader::models::ProgressResponse,
        crate::modules::reader::models::UpdateProgressRequest,
        // task_man
        crate::modules::task_man::models::StartBody,
    )),
    tags(
        (name = "认证", description = "注册/登录/登出/session/公开配置"),
        (name = "小说管理", description = "上传/列表/详情/删除/下载/封面/文件夹"),
        (name = "阅读", description = "目录/章节正文/阅读进度"),
        (name = "任务管理", description = "精翻任务的创建/详情/列表/取消/删除"),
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
