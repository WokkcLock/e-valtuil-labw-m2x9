use std::env;

#[derive(Debug, Clone)]
pub struct Config {
    pub app_host: String,
    pub app_port: u16,
    pub app_base_url: String,
    pub database_url: String,
    pub upload_dir: String,
    pub cover_dir: String,
    pub session_secret: String,
    pub session_ttl_seconds: i64,
    pub session_cookie_secure: bool,
    pub auth_registration_enabled: bool,
    pub auth_verify_code_ttl_seconds: i64,
    pub auth_verify_code_resend_cooldown_seconds: i64,
    pub auth_verify_code_max_attempts: i32,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_username: String,
    pub smtp_password: String,
    pub smtp_from: String,
    pub smtp_use_starttls: bool,
    pub openai_api_key: String,
    pub openai_base_url: String,
    pub openai_default_model: String,
    pub openai_timeout_seconds: u64,
    pub llm_rate_limit_per_min: u32,
    pub llm_rate_limit_burst: u32,
    pub llm_max_concurrency: u32,
    pub cache_l1_capacity: usize,
    pub cache_l1_ttl_seconds: u64,
    pub cache_l1_enabled: bool,
    pub section_split_chars: i32,
    pub prefetch_window_size: i32,
    pub prefetch_segments_ahead: i32,
    pub prefetch_batch_chars: i32,
    pub prefetch_concurrency: i32,
    pub upload_max_mb: u64,
    pub rate_limit_login_per_min: u32,
    pub rate_limit_upload_per_min: u32,
    pub rate_limit_translate_per_min: u32,
    pub translation_target_language: String,
    pub app_cors_allow_any: bool,
}

impl Config {
    pub fn from_env() -> Self {
        Self {
            app_host: env_or("APP_HOST", "0.0.0.0".into()),
            app_port: env_or_parse("APP_PORT", 8080),
            app_base_url: env_or("APP_BASE_URL", "http://localhost:8080".into()),
            database_url: env_or(
                "DATABASE_URL",
                "sqlite:./data/app.db?mode=rwc".into(),
            ),
            upload_dir: env_or("UPLOAD_DIR", "./data/uploads".into()),
            cover_dir: env_or("COVER_DIR", "./data/covers".into()),
            session_secret: env_required("SESSION_SECRET"),
            session_ttl_seconds: env_or_parse("SESSION_TTL_SECONDS", 2_592_000),
            session_cookie_secure: env_or_parse("SESSION_COOKIE_SECURE", true),
            auth_registration_enabled: env_or_parse("AUTH_REGISTRATION_ENABLED", false),
            auth_verify_code_ttl_seconds: env_or_parse(
                "AUTH_VERIFY_CODE_TTL_SECONDS",
                600,
            ),
            auth_verify_code_resend_cooldown_seconds: env_or_parse(
                "AUTH_VERIFY_CODE_RESEND_COOLDOWN_SECONDS",
                60,
            ),
            auth_verify_code_max_attempts: env_or_parse(
                "AUTH_VERIFY_CODE_MAX_ATTEMPTS",
                5,
            ),
            smtp_host: env_or("SMTP_HOST", String::new()),
            smtp_port: env_or_parse("SMTP_PORT", 587),
            smtp_username: env_or("SMTP_USERNAME", String::new()),
            smtp_password: env_or("SMTP_PASSWORD", String::new()),
            smtp_from: env_or("SMTP_FROM", String::new()),
            smtp_use_starttls: env_or_parse("SMTP_USE_STARTTLS", true),
            openai_api_key: env_or("OPENAI_API_KEY", String::new()),
            openai_base_url: env_or(
                "OPENAI_BASE_URL",
                "https://api.openai.com/v1".into(),
            ),
            openai_default_model: env_or("OPENAI_DEFAULT_MODEL", "gpt-4.1-mini".into()),
            openai_timeout_seconds: env_or_parse("OPENAI_TIMEOUT_SECONDS", 20),
            llm_rate_limit_per_min: env_or_parse("LLM_RATE_LIMIT_PER_MIN", 60),
            llm_rate_limit_burst: env_or_parse("LLM_RATE_LIMIT_BURST", 10),
            llm_max_concurrency: env_or_parse("LLM_MAX_CONCURRENCY", 2),
            cache_l1_capacity: env_or_parse("CACHE_L1_CAPACITY", 2000),
            cache_l1_ttl_seconds: env_or_parse("CACHE_L1_TTL_SECONDS", 86400),
            cache_l1_enabled: env_or_parse("CACHE_L1_ENABLED", true),
            section_split_chars: env_or_parse("SECTION_SPLIT_CHARS", 1200),
            prefetch_window_size: env_or_parse("PREFETCH_WINDOW_SIZE", 3),
            prefetch_segments_ahead: env_or_parse("PREFETCH_SEGMENTS_AHEAD", 3),
            prefetch_batch_chars: env_or_parse("PREFETCH_BATCH_CHARS", 1200),
            prefetch_concurrency: env_or_parse("PREFETCH_CONCURRENCY", 2),
            upload_max_mb: env_or_parse("UPLOAD_MAX_MB", 50),
            rate_limit_login_per_min: env_or_parse("RATE_LIMIT_LOGIN_PER_MIN", 10),
            rate_limit_upload_per_min: env_or_parse("RATE_LIMIT_UPLOAD_PER_MIN", 20),
            rate_limit_translate_per_min: env_or_parse(
                "RATE_LIMIT_TRANSLATE_PER_MIN",
                60,
            ),
            translation_target_language: env_or("TRANSLATION_TARGET_LANGUAGE", "Chinese Simplified".into()),
            app_cors_allow_any: env_or_parse("APP_CORS_ALLOW_ANY", false),
        }
    }

    pub fn smtp_configured(&self) -> bool {
        !self.smtp_host.is_empty()
            && !self.smtp_username.is_empty()
            && !self.smtp_password.is_empty()
    }
}

fn env_or(key: &str, default: String) -> String {
    env::var(key).unwrap_or(default)
}

fn env_required(key: &str) -> String {
    env::var(key).unwrap_or_else(|_| panic!("{} is required", key))
}

fn env_or_parse<T: std::str::FromStr>(key: &str, default: T) -> T {
    env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}
