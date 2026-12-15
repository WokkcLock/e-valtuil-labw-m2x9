use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct Config {
    pub log_level: String,
    pub app_host: String,
    pub app_port: u16,
    pub app_base_url: String,
    pub database_url: String,
    pub upload_dir: String,
    pub cover_dir: String,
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
    pub cache_l1_capacity: usize,
    pub cache_l1_ttl_seconds: u64,
    pub cache_l1_enabled: bool,
    pub section_split_target_scalar_count: i32,
    pub upload_max_mb: u64,
    pub rate_limit_login_per_min: u32,
    pub rate_limit_upload_per_min: u32,
    pub rate_limit_translate_per_min: u32,
    pub translation_target_language: String,
    /// 当前启用的翻译流水线名称（对应 `translate::pipeline` 注册名，默认 `bootstrap_qa`）
    pub active_pipeline: String,
    pub app_cors_allow_any: bool,
    /// premium 翻译 worker 数量
    pub premium_worker_count: usize,
    /// 日志文件输出路径
    pub log_file: String,
}

/// provider 类型。序列化用 snake_case（`openai_chat` / `openai_responses`），与 TOML 的 `type` 一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    OpenaiChat,
    OpenaiResponses,
}

/// model 支持的 response_format 能力上限。默认 None（不支持）。
/// strict 模式当前仅在 JsonSchema 档触发；JsonObject 档为预留，续写路径不启用 strict。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseFormatTier {
    None,
    JsonObject,
    JsonSchema,
}
impl Default for ResponseFormatTier {
    fn default() -> Self {
        Self::None
    }
}

impl ProviderKind {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "openai_chat" => Ok(Self::OpenaiChat),
            "openai_responses" => Ok(Self::OpenaiResponses),
            other => Err(anyhow::anyhow!(
                "unsupported provider type: {other} (expected openai_chat/openai_responses)"
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OpenaiChat => "openai_chat",
            Self::OpenaiResponses => "openai_responses",
        }
    }
}

/// 一个 LLM provider 的配置。
///
/// 同一个结构既承载 TOML（bench 专用，经 `RawProviderConfig` 解析）也直接作为
/// 设置页 API 的 JSON 形态与 `user_llm_providers` 表的内容，所以带 serde 默认值：
/// JSON 里省略的字段与 TOML 省略时取同一个默认值。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LlmProviderConfig {
    pub kind: ProviderKind,
    /// API JSON 里留空表示「沿用已存的 key」（仅更新时允许）
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub base_url: String,
    /// Chat Completions 接口相对路径（默认 `"/chat/completions"`，支持 `{{model}}` 占位符）
    #[serde(default = "default_chat_path")]
    pub chat_path: String,
    /// 自定义 HTTP 请求头模板（支持 `{{session_id}}` / `{{request_id}}` / `{{model}}` / `{{api_key}}`；
    /// 设为 `""` 可显式抑制默认头如 `Authorization`）
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default = "default_openai_timeout_seconds")]
    pub timeout_seconds: u64,
    /// 是否启用流式（SSE）响应，规避代理层 524 超时。
    #[serde(default = "default_true")]
    pub stream: bool,
    #[serde(default)]
    pub default_model: String,
    #[serde(default = "default_temperature")]
    pub default_temperature: f32,
    #[serde(default)]
    pub models: HashMap<String, LlmModelConfig>,
    /// bootstrap 一次 LLM 调用的参考文本大小（scalar 数），
    /// 按 section 累积逼近但不超过此值。与模型上下文窗口相关，留有余量。
    #[serde(default = "default_bootstrap_segment_size")]
    pub bootstrap_segment_size: usize,
    /// 翻译 segment 目标大小（scalar 数）；翻译输出规模相关，默认 10000
    #[serde(default = "default_translation_segment_size")]
    pub translation_segment_size: usize,
    /// 每分钟允许的 LLM 请求总数，None 则不限流
    #[serde(default)]
    pub rate_limit_per_min: Option<u32>,
    /// 同时进行的最大 LLM 请求数
    #[serde(default)]
    pub max_concurrency: Option<u32>,
}

impl AsRef<LlmProviderConfig> for LlmProviderConfig {
    fn as_ref(&self) -> &LlmProviderConfig {
        self
    }
}

impl LlmProviderConfig {
    /// 设置页保存前的基本校验（api_key 允许为空，由调用方决定创建时是否必填）。
    pub fn validate(&self) -> Result<()> {
        if self.base_url.trim().is_empty() {
            anyhow::bail!("base_url is required");
        }
        if !(self.base_url.starts_with("http://") || self.base_url.starts_with("https://")) {
            anyhow::bail!("base_url must start with http:// or https://");
        }
        if self.default_model.trim().is_empty() {
            anyhow::bail!("default_model is required");
        }
        if self.timeout_seconds == 0 {
            anyhow::bail!("timeout_seconds must be greater than 0");
        }
        if !self.chat_path.starts_with('/') {
            anyhow::bail!("chat_path must start with '/'");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LlmModelConfig {
    #[serde(default = "default_json_object")]
    pub extra_params: serde_json::Value,
    /// model 级自定义 HTTP 请求头模板（大小写不敏感合并覆盖 provider 级 `headers`；设为 `""` 可取消继承）
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub bootstrap_segment_size: Option<usize>,
    /// model 级翻译段大小覆盖（scalar 数）；None 则回退 provider 级
    #[serde(default)]
    pub translation_segment_size: Option<usize>,
    /// model 支持的 response_format 能力上限，默认 None
    #[serde(default)]
    pub response_format: ResponseFormatTier,
}

impl Config {
    pub fn load() -> Result<Self> {
        if let Ok(path) = std::env::var("BACKEND_CONFIG_PATH") {
            return Self::from_path(Path::new(&path));
        }

        for path in Self::default_locations() {
            if path.exists() {
                return Self::from_path(&path);
            }
        }

        Err(anyhow::anyhow!(
            "backend config file not found (tried ./backend-config.toml and ./server/backend-config.toml)"
        ))
    }

    pub fn from_path(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read config file: {}", path.display()))?;
        let raw: RawConfig = toml::from_str(&content)
            .with_context(|| format!("failed to parse TOML config: {}", path.display()))?;
        Self::from_raw(raw)
    }

    fn from_raw(raw: RawConfig) -> Result<Self> {
        // LLM provider 不再来自本文件：Web 服务按用户从 user_llm_providers 表装载（见 translate::provider_resolver），
        // TOML 的 [llm]/[providers.*] 只给 bench 用。
        Ok(Self {
            log_level: raw.log_level,
            app_host: raw.app_host,
            app_port: raw.app_port,
            app_base_url: raw.app_base_url,
            database_url: raw.database_url,
            upload_dir: raw.upload_dir,
            cover_dir: raw.cover_dir,
            session_ttl_seconds: raw.session_ttl_seconds,
            session_cookie_secure: raw.session_cookie_secure,
            auth_registration_enabled: raw.auth_registration_enabled,
            auth_verify_code_ttl_seconds: raw.auth_verify_code_ttl_seconds,
            auth_verify_code_resend_cooldown_seconds: raw.auth_verify_code_resend_cooldown_seconds,
            auth_verify_code_max_attempts: raw.auth_verify_code_max_attempts,
            smtp_host: raw.smtp_host,
            smtp_port: raw.smtp_port,
            smtp_username: raw.smtp_username,
            smtp_password: raw.smtp_password,
            smtp_from: raw.smtp_from,
            smtp_use_starttls: raw.smtp_use_starttls,
            cache_l1_capacity: raw.cache_l1_capacity,
            cache_l1_ttl_seconds: raw.cache_l1_ttl_seconds,
            cache_l1_enabled: raw.cache_l1_enabled,
            section_split_target_scalar_count: raw.section_split_target_scalar_count,
            upload_max_mb: raw.upload_max_mb,
            rate_limit_login_per_min: raw.rate_limit_login_per_min,
            rate_limit_upload_per_min: raw.rate_limit_upload_per_min,
            rate_limit_translate_per_min: raw.rate_limit_translate_per_min,
            translation_target_language: raw.translation_target_language,
            active_pipeline: raw.active_pipeline,
            app_cors_allow_any: raw.app_cors_allow_any,
            premium_worker_count: raw.premium_worker_count,
            log_file: raw.log_file,
        })
    }

    pub fn smtp_configured(&self) -> bool {
        !self.smtp_host.is_empty()
            && !self.smtp_username.is_empty()
            && !self.smtp_password.is_empty()
    }

    fn default_locations() -> Vec<PathBuf> {
        vec![
            PathBuf::from("backend-config.toml"),
            PathBuf::from("server/backend-config.toml"),
        ]
    }
}

/// 纯 LLM 模型池配置（不含任何 Web/SMTP/Session 字段）。
///
/// - `bench` 独立使用（如 `crates/bench/llm.toml`），与生产 `backend-config.toml` 彻底隔离；
/// - 同时 100% 兼容直接读取 `server/backend-config.toml`（自动忽略其中的 Web 字段）。
#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub translation_target_language: String,
    pub section_split_target_scalar_count: i32,
    pub active_provider: Option<String>,
    pub providers: HashMap<String, LlmProviderConfig>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawLlmOnlyConfig {
    #[serde(default = "default_translation_target_language")]
    translation_target_language: String,
    #[serde(default = "default_section_split_target_scalar_count")]
    section_split_target_scalar_count: i32,
    #[serde(default)]
    llm: Option<RawLlmConfig>,
    #[serde(default)]
    providers: HashMap<String, RawProviderConfig>,
}

impl LlmConfig {
    pub fn from_path(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read LLM config file: {}", path.display()))?;
        Self::from_toml_str(&content)
            .with_context(|| format!("failed to parse LLM TOML config: {}", path.display()))
    }

    pub fn from_toml_str(content: &str) -> Result<Self> {
        let raw: RawLlmOnlyConfig = toml::from_str(content)?;
        let providers = parse_providers(raw.providers)?;
        let active_provider = raw.llm.map(|l| l.active_provider);
        Ok(Self {
            translation_target_language: raw.translation_target_language,
            section_split_target_scalar_count: raw.section_split_target_scalar_count,
            active_provider,
            providers,
        })
    }

    /// 按显式 provider 名称或默认 `active_provider`（若只有 1 个 provider 则自动回退该 provider）取出配置。
    pub fn resolve_provider(&self, requested: Option<&str>) -> Result<(String, &LlmProviderConfig)> {
        let chosen = if let Some(name) = requested.filter(|s| !s.trim().is_empty()) {
            name.to_string()
        } else if let Some(ref active) = self.active_provider {
            active.clone()
        } else if self.providers.len() == 1 {
            self.providers.keys().next().unwrap().clone()
        } else {
            let names: Vec<&String> = self.providers.keys().collect();
            anyhow::bail!(
                "multiple providers configured ({:?}) and no `provider` / `[llm].active_provider` specified",
                names
            );
        };

        let cfg = self.providers.get(&chosen).ok_or_else(|| {
            let names: Vec<&String> = self.providers.keys().collect();
            anyhow::anyhow!(
                "provider '{}' not found in LLM config (available: {:?})",
                chosen,
                names
            )
        })?;
        Ok((chosen, cfg))
    }

    /// 解析 `(provider_name, provider_cfg, model_id)`；model 未指定时回退该 provider 的 `default_model`。
    pub fn resolve_provider_and_model(
        &self,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<(String, &LlmProviderConfig, String)> {
        let (pname, pcfg) = self.resolve_provider(provider)?;
        let model_id = model
            .filter(|m| !m.trim().is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| pcfg.default_model.clone());
        Ok((pname, pcfg, model_id))
    }

    /// 构造仅用于翻译引擎 `PipelineRunContext` 的最小 `Config`（不依赖任何 Web/SMTP 项）。
    pub fn to_translation_config(&self, active_provider: &str, active_pipeline: &str) -> Result<Config> {
        if !self.providers.contains_key(active_provider) {
            anyhow::bail!("active_provider '{}' not found in LlmConfig", active_provider);
        }
        Ok(Config {
            log_level: default_log_level(),
            app_host: default_app_host(),
            app_port: default_app_port(),
            app_base_url: default_app_base_url(),
            database_url: default_database_url(),
            upload_dir: default_upload_dir(),
            cover_dir: default_cover_dir(),
            session_ttl_seconds: default_session_ttl_seconds(),
            session_cookie_secure: false,
            auth_registration_enabled: false,
            auth_verify_code_ttl_seconds: default_auth_verify_code_ttl_seconds(),
            auth_verify_code_resend_cooldown_seconds: default_auth_verify_code_resend_cooldown_seconds(),
            auth_verify_code_max_attempts: default_auth_verify_code_max_attempts(),
            smtp_host: String::new(),
            smtp_port: default_smtp_port(),
            smtp_username: String::new(),
            smtp_password: String::new(),
            smtp_from: String::new(),
            smtp_use_starttls: true,
            cache_l1_capacity: default_cache_l1_capacity(),
            cache_l1_ttl_seconds: default_cache_l1_ttl_seconds(),
            cache_l1_enabled: false,
            section_split_target_scalar_count: self.section_split_target_scalar_count,
            upload_max_mb: default_upload_max_mb(),
            rate_limit_login_per_min: default_rate_limit_login_per_min(),
            rate_limit_upload_per_min: default_rate_limit_upload_per_min(),
            rate_limit_translate_per_min: default_rate_limit_translate_per_min(),
            translation_target_language: self.translation_target_language.clone(),
            active_pipeline: active_pipeline.to_string(),
            app_cors_allow_any: true,
            premium_worker_count: 1,
            log_file: default_log_file(),
        })
    }
}

fn parse_providers(
    raw_providers: HashMap<String, RawProviderConfig>,
) -> Result<HashMap<String, LlmProviderConfig>> {
    if raw_providers.is_empty() {
        return Err(anyhow::anyhow!(
            "config.providers is empty; define at least one provider"
        ));
    }

    let mut providers = HashMap::new();
    for (name, p) in raw_providers {
        let kind = ProviderKind::parse(&p.provider_type)?;
        let mut models = HashMap::new();
        for (model_name, m) in p.models {
            let extra_params = m
                .extra_params
                .map(toml_value_to_json)
                .unwrap_or_else(|| serde_json::json!({}));
            models.insert(
                model_name,
                LlmModelConfig {
                    extra_params,
                    headers: m.headers,
                    bootstrap_segment_size: m.bootstrap_segment_size,
                    translation_segment_size: m.translation_segment_size,
                    response_format: m.response_format,
                },
            );
        }
        providers.insert(
            name,
            LlmProviderConfig {
                kind,
                api_key: p.api_key,
                base_url: p.base_url,
                chat_path: p.chat_path,
                headers: p.headers,
                timeout_seconds: p.timeout_seconds,
                stream: p.stream,
                default_model: p.default_model,
                default_temperature: p.default_temperature,
                bootstrap_segment_size: p.bootstrap_segment_size,
                translation_segment_size: p.translation_segment_size,
                rate_limit_per_min: p.rate_limit_per_min,
                max_concurrency: p.max_concurrency,
                models,
            },
        );
    }
    Ok(providers)
}

fn toml_value_to_json(value: toml::Value) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or_else(|_| serde_json::json!({}))
}

fn default_json_object() -> serde_json::Value {
    serde_json::json!({})
}

#[derive(Debug, Clone, Deserialize)]
struct RawConfig {
    #[serde(default = "default_log_level")]
    log_level: String,
    #[serde(default = "default_app_host")]
    app_host: String,
    #[serde(default = "default_app_port")]
    app_port: u16,
    #[serde(default = "default_app_base_url")]
    app_base_url: String,
    #[serde(default = "default_database_url")]
    database_url: String,
    #[serde(default = "default_upload_dir")]
    upload_dir: String,
    #[serde(default = "default_cover_dir")]
    cover_dir: String,
    #[serde(default = "default_session_ttl_seconds")]
    session_ttl_seconds: i64,
    #[serde(default = "default_true")]
    session_cookie_secure: bool,
    #[serde(default = "default_false")]
    auth_registration_enabled: bool,
    #[serde(default = "default_auth_verify_code_ttl_seconds")]
    auth_verify_code_ttl_seconds: i64,
    #[serde(default = "default_auth_verify_code_resend_cooldown_seconds")]
    auth_verify_code_resend_cooldown_seconds: i64,
    #[serde(default = "default_auth_verify_code_max_attempts")]
    auth_verify_code_max_attempts: i32,
    #[serde(default)]
    smtp_host: String,
    #[serde(default = "default_smtp_port")]
    smtp_port: u16,
    #[serde(default)]
    smtp_username: String,
    #[serde(default)]
    smtp_password: String,
    #[serde(default)]
    smtp_from: String,
    #[serde(default = "default_true")]
    smtp_use_starttls: bool,
    #[serde(default = "default_cache_l1_capacity")]
    cache_l1_capacity: usize,
    #[serde(default = "default_cache_l1_ttl_seconds")]
    cache_l1_ttl_seconds: u64,
    #[serde(default = "default_true")]
    cache_l1_enabled: bool,
    #[serde(default = "default_section_split_target_scalar_count")]
    section_split_target_scalar_count: i32,
    #[serde(default = "default_upload_max_mb")]
    upload_max_mb: u64,
    #[serde(default = "default_rate_limit_login_per_min")]
    rate_limit_login_per_min: u32,
    #[serde(default = "default_rate_limit_upload_per_min")]
    rate_limit_upload_per_min: u32,
    #[serde(default = "default_rate_limit_translate_per_min")]
    rate_limit_translate_per_min: u32,
    #[serde(default = "default_translation_target_language")]
    translation_target_language: String,
    #[serde(default = "default_active_pipeline")]
    active_pipeline: String,
    #[serde(default = "default_false")]
    app_cors_allow_any: bool,
    /// premium 翻译 worker 数量，默认 2
    #[serde(default = "default_premium_worker_count")]
    premium_worker_count: usize,
    /// 日志文件输出路径，默认 ./logs/app.log
    #[serde(default = "default_log_file")]
    log_file: String,
}

#[derive(Debug, Clone, Deserialize)]
struct RawLlmConfig {
    #[serde(default = "default_llm_active_provider")]
    active_provider: String,
}

impl Default for RawLlmConfig {
    fn default() -> Self {
        Self {
            active_provider: default_llm_active_provider(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct RawProviderConfig {
    #[serde(rename = "type")]
    provider_type: String,
    api_key: String,
    base_url: String,
    #[serde(default = "default_chat_path")]
    chat_path: String,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default = "default_openai_timeout_seconds")]
    timeout_seconds: u64,
    /// 是否对流式响应（stream=true）以规避代理层 524 超时（如 windhub.cc 的 125s 阈值）。
    /// 流式下首字节几秒即到，长输出生成不会再被中转代理掐断。默认开启。
    #[serde(default = "default_true")]
    stream: bool,
    default_model: String,
    #[serde(default = "default_temperature")]
    default_temperature: f32,
    /// bootstrap 单次调用参考文本大小（scalar 数），留余量约为上下文窗口的 30-40%
    #[serde(default = "default_bootstrap_segment_size")]
    bootstrap_segment_size: usize,
    #[serde(default = "default_translation_segment_size")]
    translation_segment_size: usize,
    /// 每分钟允许的 LLM 请求总数，不配置则不限流
    rate_limit_per_min: Option<u32>,
    /// 同时进行的最大 LLM 请求数
    max_concurrency: Option<u32>,

    #[serde(default)]
    models: HashMap<String, RawModelConfig>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawModelConfig {
    extra_params: Option<toml::Value>,
    #[serde(default)]
    headers: HashMap<String, String>,
    bootstrap_segment_size: Option<usize>,
    /// model 级翻译段大小覆盖（scalar 数）；None 则回退 provider 级 translation_segment_size
    translation_segment_size: Option<usize>,
    #[serde(default)]
    response_format: ResponseFormatTier,
}

fn default_log_level() -> String {
    "info".into()
}
fn default_app_host() -> String {
    "0.0.0.0".into()
}
fn default_app_port() -> u16 {
    8080
}
fn default_app_base_url() -> String {
    "http://localhost:8080".into()
}
fn default_database_url() -> String {
    "sqlite:./data/app.db?mode=rwc".into()
}
fn default_upload_dir() -> String {
    "./data/uploads".into()
}
fn default_cover_dir() -> String {
    "./data/covers".into()
}
fn default_session_ttl_seconds() -> i64 {
    2_592_000
}
fn default_auth_verify_code_ttl_seconds() -> i64 {
    600
}
fn default_auth_verify_code_resend_cooldown_seconds() -> i64 {
    60
}
fn default_auth_verify_code_max_attempts() -> i32 {
    5
}
fn default_smtp_port() -> u16 {
    587
}
fn default_cache_l1_capacity() -> usize {
    2000
}
fn default_cache_l1_ttl_seconds() -> u64 {
    86400
}
fn default_section_split_target_scalar_count() -> i32 {
    400
}
/// 128k context window 约留 30% 给 segment，约 40k scalar（1 汉字 ≈ 1.5 token）
fn default_bootstrap_segment_size() -> usize {
    20_000
}
fn default_translation_segment_size() -> usize {
    10000
}
fn default_upload_max_mb() -> u64 {
    50
}
fn default_rate_limit_login_per_min() -> u32 {
    10
}
fn default_rate_limit_upload_per_min() -> u32 {
    20
}
fn default_rate_limit_translate_per_min() -> u32 {
    60
}
fn default_translation_target_language() -> String {
    "Chinese Simplified".into()
}
fn default_active_pipeline() -> String {
    "bootstrap_qa".into()
}
fn default_llm_active_provider() -> String {
    "default".into()
}
fn default_openai_timeout_seconds() -> u64 {
    20
}
fn default_chat_path() -> String {
    "/chat/completions".into()
}
fn default_temperature() -> f32 {
    0.3
}
fn default_true() -> bool {
    true
}
fn default_false() -> bool {
    false
}
fn default_premium_worker_count() -> usize {
    2
}
fn default_log_file() -> String {
    "./logs/app.log".into()
}

#[cfg(test)]
mod response_format_tests {
    use super::*;

    #[test]
    fn tier_serde_snake_case() {
        let none: ResponseFormatTier = serde_json::from_str("\"none\"").unwrap();
        assert_eq!(none, ResponseFormatTier::None);
        let obj: ResponseFormatTier = serde_json::from_str("\"json_object\"").unwrap();
        assert_eq!(obj, ResponseFormatTier::JsonObject);
        let schema: ResponseFormatTier = serde_json::from_str("\"json_schema\"").unwrap();
        assert_eq!(schema, ResponseFormatTier::JsonSchema);
    }

    #[test]
    fn tier_default_is_none() {
        assert_eq!(ResponseFormatTier::default(), ResponseFormatTier::None);
    }

    #[test]
    fn tier_serde_roundtrip() {
        let s = serde_json::to_string(&ResponseFormatTier::JsonSchema).unwrap();
        assert_eq!(s, "\"json_schema\"");
    }

    #[test]
    fn tier_unknown_rejected() {
        // 锁定：不接受 OpenAI 的 "auto" 档等未知值，防用户误填后静默降级为 None
        assert!(serde_json::from_str::<ResponseFormatTier>("\"auto\"").is_err());
    }

    #[test]
    fn parses_provider_and_model_headers_and_chat_path() {
        let toml_str = r#"
[llm]
active_provider = "gw"

[providers.gw]
type = "openai_chat"
base_url = "https://example.com"
chat_path = "/openai/deployments/{{model}}/chat/completions?api-version=2024-10-21"
api_key = "k"
default_model = "m1"
headers = { "User-Agent" = "elab-rs/0.1", "x-session" = "{{session_id}}" }

[providers.gw.models."m1"]
headers = { "X-Model-Tag" = "custom" }

[providers.plain]
type = "openai_chat"
base_url = "https://api.deepseek.com/v1"
api_key = "k2"
default_model = "deepseek-chat"
"#;
        let raw: RawLlmOnlyConfig = toml::from_str(toml_str).expect("parse toml");
        let providers = parse_providers(raw.providers).expect("parse providers");

        let gw = providers.get("gw").unwrap();
        assert_eq!(
            gw.chat_path,
            "/openai/deployments/{{model}}/chat/completions?api-version=2024-10-21"
        );
        assert_eq!(gw.headers.get("User-Agent").map(String::as_str), Some("elab-rs/0.1"));
        assert_eq!(gw.headers.get("x-session").map(String::as_str), Some("{{session_id}}"));
        let m1 = gw.models.get("m1").unwrap();
        assert_eq!(m1.headers.get("X-Model-Tag").map(String::as_str), Some("custom"));

        let plain = providers.get("plain").unwrap();
        assert_eq!(plain.chat_path, "/chat/completions");
        assert!(plain.headers.is_empty());
    }
}
