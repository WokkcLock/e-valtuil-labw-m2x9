use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// 账户列表里的一项。
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminUserItem {
    /// 用户 ID
    pub id: String,
    /// 邮箱（登录名）
    pub email: String,
    /// 管理员：可以管理账户
    pub is_admin: bool,
    /// 创建时间（Unix 秒）
    pub created_at: i64,
}

impl From<common::entities::users::Model> for AdminUserItem {
    fn from(m: common::entities::users::Model) -> Self {
        Self {
            id: m.id,
            email: m.email,
            is_admin: m.is_admin,
            created_at: m.created_at,
        }
    }
}

/// GET /admin/users 的响应。
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminUserListResponse {
    /// 全部账户，按创建时间排序
    pub items: Vec<AdminUserItem>,
}

/// POST /admin/users 的请求。
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateUserBody {
    /// 邮箱（登录名；去空格并转小写）
    pub email: String,
    /// 初始密码，至少 8 位
    pub password: String,
}

/// POST /admin/users/{id}/password 的请求。
#[derive(Debug, Deserialize, ToSchema)]
pub struct ResetPasswordBody {
    /// 新密码，至少 8 位
    pub password: String,
}
