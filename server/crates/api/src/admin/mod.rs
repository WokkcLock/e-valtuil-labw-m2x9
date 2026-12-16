//! 账户管理：管理员列出 / 新建账户、重置密码（/api/v1/admin/users*）。
//!
//! 第一个管理员由部署时的 BOOTSTRAP_DEFAULT_* 创建（`app admin user create --admin`），
//! 之后在设置页「账户管理」里建其他账户。自助注册走邮箱验证码，与这里无关。

pub mod handlers;
pub mod models;
pub mod routes;
