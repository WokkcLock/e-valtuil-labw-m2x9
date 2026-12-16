//! `bootstrap_qa` 流水线的运行参数（来自 `PipelineRunOptions::params`，JSON 对象）。
//!
//! 分段长度属于流水线策略而不是 provider 配置：同一条 provider 可被多条流水线装载，
//! 「一次调用塞多少文本」由各流水线自己决定。
//!
//! | 参数 | 默认 | 含义 |
//! |---|---|---|
//! | `bootstrap_segment_size` | 20000 | 预分析阶段一次 LLM 调用的参考文本大小（scalar 数），按 section 累积逼近但不超过 |
//! | `translation_segment_size` | 10000 | 翻译阶段 segment 目标大小（scalar 数） |
//!
//! `params` 为 `null` / `{}` 时全部取默认；未知键报错，避免拼写错误被静默忽略。

use common::error::{AppError, AppResult};
use serde::{Deserialize, Serialize};

/// 预分析一次调用的参考文本大小（scalar 数）。按 128k 上下文约留 30% 给 segment 估算，偏保守。
pub const DEFAULT_BOOTSTRAP_SEGMENT_SIZE: usize = 20_000;
/// 翻译 segment 目标大小（scalar 数），与翻译输出规模相关。
pub const DEFAULT_TRANSLATION_SEGMENT_SIZE: usize = 10_000;
/// 发给模型的采样温度：预分析与翻译共用。流水线策略，不属于 provider 配置。
pub const DEFAULT_TEMPERATURE: f32 = 0.3;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BootstrapQaParams {
    pub bootstrap_segment_size: usize,
    pub translation_segment_size: usize,
    /// 采样温度。
    pub temperature: f32,
}

impl Default for BootstrapQaParams {
    fn default() -> Self {
        Self {
            bootstrap_segment_size: DEFAULT_BOOTSTRAP_SEGMENT_SIZE,
            translation_segment_size: DEFAULT_TRANSLATION_SEGMENT_SIZE,
            temperature: DEFAULT_TEMPERATURE,
        }
    }
}

impl BootstrapQaParams {
    /// 流水线固定叠加到每次 LLM 请求上的参数。
    pub fn extra_param_overlay(&self) -> serde_json::Value {
        serde_json::json!({ "temperature": self.temperature })
    }

    /// 从任务参数解析；`null` 取默认。
    pub fn from_value(value: &serde_json::Value) -> AppResult<Self> {
        if value.is_null() {
            return Ok(Self::default());
        }
        serde_json::from_value(value.clone())
            .map_err(|err| AppError::BadRequest(format!("invalid bootstrap_qa params: {err}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_and_empty_object_take_defaults() {
        assert_eq!(BootstrapQaParams::from_value(&serde_json::Value::Null).unwrap(), BootstrapQaParams::default());
        assert_eq!(BootstrapQaParams::from_value(&serde_json::json!({})).unwrap(), BootstrapQaParams::default());
        assert_eq!(BootstrapQaParams::default().bootstrap_segment_size, 20_000);
        assert_eq!(BootstrapQaParams::default().translation_segment_size, 10_000);
    }

    #[test]
    fn explicit_values_are_kept() {
        let p = BootstrapQaParams::from_value(&serde_json::json!({ "bootstrap_segment_size": 1, "translation_segment_size": 2 })).unwrap();
        assert_eq!((p.bootstrap_segment_size, p.translation_segment_size), (1, 2));
    }

    #[test]
    fn unknown_key_or_wrong_type_is_rejected() {
        assert!(BootstrapQaParams::from_value(&serde_json::json!({ "bootstrap_segment": 1 })).is_err());
        assert!(BootstrapQaParams::from_value(&serde_json::json!({ "translation_segment_size": "big" })).is_err());
    }
}
