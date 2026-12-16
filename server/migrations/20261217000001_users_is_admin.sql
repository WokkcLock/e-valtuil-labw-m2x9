-- 管理员标记：部署时由 BOOTSTRAP_DEFAULT_* 建的首个账号是管理员，之后在设置页「账户管理」里建其他账号
ALTER TABLE users ADD COLUMN is_admin INTEGER NOT NULL DEFAULT 0;
