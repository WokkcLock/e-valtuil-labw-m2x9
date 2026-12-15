//! 用户级 LLM provider（`user_llm_providers` 表）与 `LlmProviderConfig` 之间的转换，
//! api（设置页 CRUD、连接测试）与 translate（任务开始时装载槽位）共用。

use anyhow::{Context, Result};
use crate::config::{LlmModelConfig, LlmProviderConfig, ProviderKind};
use crate::entities::user_llm_providers as P;
use std::collections::HashMap;

/// 把数据库行还原成可直接建 `LlmClient` 的 provider 配置。
pub fn provider_config_from_row(row: &P::Model) -> Result<LlmProviderConfig> {
    let kind = ProviderKind::parse(&row.kind)?;
    let headers: HashMap<String, String> =
        serde_json::from_str(&row.headers_json).context("provider.headers_json")?;
    let models: HashMap<String, LlmModelConfig> =
        serde_json::from_str(&row.models_json).context("provider.models_json")?;
    Ok(LlmProviderConfig {
        kind,
        api_key: row.api_key.clone(),
        base_url: row.base_url.clone(),
        chat_path: row.chat_path.clone(),
        headers,
        timeout_seconds: row.timeout_seconds.max(0) as u64,
        stream: row.stream,
        default_model: row.default_model.clone(),
        default_temperature: row.default_temperature,
        models,
        bootstrap_segment_size: row.bootstrap_segment_size.max(0) as usize,
        translation_segment_size: row.translation_segment_size.max(0) as usize,
        rate_limit_per_min: row.rate_limit_per_min.map(|v| v.max(0) as u32),
        max_concurrency: row.max_concurrency.map(|v| v.max(0) as u32),
    })
}

/// 可供装载的 model 列表：provider 的 default_model 在首位，其余是 models 里登记的 key（去重、字典序）。
pub fn model_options(cfg: &LlmProviderConfig) -> Vec<String> {
    let mut extra: Vec<String> = cfg
        .models
        .keys()
        .filter(|m| m.as_str() != cfg.default_model)
        .cloned()
        .collect();
    extra.sort();
    let mut out = Vec::with_capacity(extra.len() + 1);
    out.push(cfg.default_model.clone());
    out.extend(extra);
    out
}

/// 密钥脱敏：只保留末 4 位，其余打成 `*`。
pub fn mask_secret(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    let keep = chars.len().min(4);
    format!(
        "{}{}",
        "*".repeat(chars.len() - keep),
        chars[chars.len() - keep..].iter().collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_secret_keeps_last_four() {
        assert_eq!(mask_secret("sk-abcdef1234"), "*".repeat(7) + "1234");
        assert_eq!(mask_secret("ab"), "**");
        assert_eq!(mask_secret(""), "");
    }

    #[test]
    fn model_options_puts_default_first() {
        let cfg = LlmProviderConfig {
            kind: ProviderKind::OpenaiChat,
            api_key: "k".into(),
            base_url: "http://x".into(),
            chat_path: "/chat/completions".into(),
            headers: HashMap::new(),
            timeout_seconds: 1,
            stream: false,
            default_model: "b".into(),
            default_temperature: 0.3,
            models: HashMap::from([
                ("a".to_string(), LlmModelConfig::default()),
                ("b".to_string(), LlmModelConfig::default()),
                ("c".to_string(), LlmModelConfig::default()),
            ]),
            bootstrap_segment_size: 1,
            translation_segment_size: 1,
            rate_limit_per_min: None,
            max_concurrency: None,
        };
        assert_eq!(model_options(&cfg), vec!["b", "a", "c"]);
    }
}
