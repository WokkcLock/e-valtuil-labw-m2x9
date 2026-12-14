//! `jsonl_window` 的可调参数。
//!
//! 全部字段带默认值：生产环境不传 `params` 即走默认，bench 通过 profile 的 `[pipeline_params]` 覆盖。
//! 未知的键直接报错，避免参数名写错却静默落回默认值。

use common::error::{AppError, AppResult};
use serde::{Deserialize, Serialize};

use crate::pipelines::jsonl_window::token_count;

/// 单块输入 token 预算（按 o200k 计），`0` 表示一条一块。
pub const DEFAULT_INPUT_TOKEN_LIMIT: usize = 768;

/// 多条的块失败后先对半切，切满这么多轮再逐条执行。
pub const HALVING_ROUNDS: u32 = 2;

/// 单条的块首次执行后的额外重试次数。
pub const SINGLE_RETRY_LIMIT: u32 = 1;

/// 默认并发数；全局上限仍由 `LlmClient` 的限流器约束。
pub const DEFAULT_CONCURRENCY: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JsonlWindowParams {
    /// 单块输入 token 预算，`0` 表示一条一块。
    pub input_token_limit: usize,
    /// 每块前置参考条数（同章、取原文），`0` 表示不带。
    pub preceding_context_items: usize,
    /// 每块后置参考条数（同章、取原文），`0` 表示不带。
    pub following_context_items: usize,
    /// 单个任务内的并发请求数。
    pub concurrency: usize,
    /// 是否在 system 提示词里要求先输出结构化思考段。
    pub prompt_enhancement: bool,
    /// token 计数口径：`"o200k"`（tiktoken）或 `"estimate"`（字符估算）。
    pub token_counter: String,
    /// 目标语言名，出现在提示词里；`None` 时取 `config.translation_target_language`。
    pub target_language: Option<String>,
    /// 源语言名，出现在提示词里。
    pub source_language: String,
    /// 是否在翻译前执行术语提取。
    pub glossary_extract: bool,
    /// `true` 时忽略已存的术语结果，强制重新提取。
    pub glossary_force: bool,
    /// 术语提取的最大轮次（不含最后的关系裁决）。
    pub glossary_max_rounds: u32,
    /// 入口轮采样的不连续区域数。
    pub glossary_sample_regions: usize,
    /// 每个采样区域的目标字符数（按整条取，会略超）。
    pub glossary_region_chars: usize,
    /// 之后每轮处理的未消耗种子数上限。
    pub glossary_seeds_per_round: usize,
    /// 最终保留的术语条数上限。
    pub glossary_max_entries: usize,
}

impl Default for JsonlWindowParams {
    fn default() -> Self {
        Self {
            input_token_limit: DEFAULT_INPUT_TOKEN_LIMIT,
            preceding_context_items: 0,
            following_context_items: 0,
            concurrency: DEFAULT_CONCURRENCY,
            prompt_enhancement: true,
            token_counter: token_count::O200K.to_owned(),
            target_language: None,
            source_language: "日文".to_owned(),
            glossary_extract: true,
            glossary_force: false,
            glossary_max_rounds: 4,
            glossary_sample_regions: 3,
            glossary_region_chars: 4000,
            glossary_seeds_per_round: 4,
            glossary_max_entries: 300,
        }
    }
}

impl JsonlWindowParams {
    /// 从 `PipelineRunOptions.params` 反序列化；`Null` 或空对象即默认值。
    pub fn from_value(value: &serde_json::Value) -> AppResult<Self> {
        let mut params = match value {
            serde_json::Value::Null => Self::default(),
            value => serde_json::from_value::<Self>(value.clone()).map_err(|err| {
                AppError::BadRequest(format!("invalid jsonl_window params: {err}"))
            })?,
        };
        params.normalize();
        Ok(params)
    }

    /// 把无意义的取值收到最小有效值，避免 0 并发或 0 采样导致空转。
    fn normalize(&mut self) {
        self.concurrency = self.concurrency.max(1);
        self.glossary_sample_regions = self.glossary_sample_regions.max(1);
        self.glossary_seeds_per_round = self.glossary_seeds_per_round.max(1);
        self.glossary_region_chars = self.glossary_region_chars.max(200);
        self.glossary_max_entries = self.glossary_max_entries.max(1);
    }

    /// 每块允许的非空行数上限，避免大量很短的条目把块撑得过大。
    pub fn line_limit(&self) -> usize {
        (self.input_token_limit / 16).max(8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn null_and_empty_object_yield_defaults() {
        assert_eq!(
            JsonlWindowParams::from_value(&serde_json::Value::Null).unwrap(),
            JsonlWindowParams::default()
        );
        assert_eq!(
            JsonlWindowParams::from_value(&json!({})).unwrap(),
            JsonlWindowParams::default()
        );
    }

    #[test]
    fn partial_object_overrides_only_given_keys() {
        let params = JsonlWindowParams::from_value(&json!({
            "input_token_limit": 512,
            "concurrency": 8,
            "target_language": "简体中文"
        }))
        .unwrap();
        assert_eq!(params.input_token_limit, 512);
        assert_eq!(params.concurrency, 8);
        assert_eq!(params.target_language.as_deref(), Some("简体中文"));
        assert_eq!(params.glossary_max_rounds, 4);
        assert_eq!(params.line_limit(), 32);
    }

    #[test]
    fn unknown_key_and_wrong_type_are_rejected() {
        let err = JsonlWindowParams::from_value(&json!({ "input_token_limt": 512 })).unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)), "got {err:?}");

        let err = JsonlWindowParams::from_value(&json!({ "concurrency": "many" })).unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)), "got {err:?}");
    }

    #[test]
    fn normalize_lifts_zero_values_to_minimum() {
        let params = JsonlWindowParams::from_value(&json!({
            "concurrency": 0,
            "glossary_sample_regions": 0,
            "glossary_seeds_per_round": 0
        }))
        .unwrap();
        assert_eq!(params.concurrency, 1);
        assert_eq!(params.glossary_sample_regions, 1);
        assert_eq!(params.glossary_seeds_per_round, 1);
    }

    #[test]
    fn line_limit_has_floor_of_eight() {
        let mut params = JsonlWindowParams::default();
        assert_eq!(params.line_limit(), 48);
        params.input_token_limit = 0;
        assert_eq!(params.line_limit(), 8);
    }
}
