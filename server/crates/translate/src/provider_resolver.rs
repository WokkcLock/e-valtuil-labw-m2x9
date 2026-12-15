//! 任务开始时按用户在设置页的「流水线装载」组装各槽位的 `LlmClient`。
//!
//! Web 服务里 LLM provider 属于用户（`user_llm_providers` 表），流水线只声明自己需要哪些槽位
//! （[`TranslationPipeline::llm_slots`]），装载关系存 `user_pipeline_bindings`。本模块把两者拼成
//! 可供 `PipelineRunContext` 使用的 `LlmSlots`，并按 (provider, updated_at, model) 缓存客户端，
//! 让同一 provider 的限流器跨任务复用。

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use common::config::{LlmApiTypes, LlmProviderConfig};
use common::entities::user_llm_providers as P;
use common::entities::user_pipeline_bindings as B;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};
use tokio::sync::Mutex;

use crate::llm_client::LlmClient;
use crate::pipeline::{LlmSlots, TranslationPipeline};

#[derive(Default)]
pub struct ProviderResolver {
    /// (provider_id, updated_at, model) → 客户端。改了 key / base_url 等配置后 updated_at 变化，旧条目自然不再命中。
    cache: Mutex<HashMap<(String, i64, String), Arc<LlmClient>>>,
    /// 不查库，所有槽位用同一个客户端（bench / 测试）。
    fixed: Option<Arc<LlmClient>>,
    /// `[llm.api_types]` 开关：装载了被关闭类型的 provider 时任务直接报错，而不是跑起来才 panic。
    api_types: LlmApiTypes,
}

impl ProviderResolver {
    /// `api_types` 来自配置 `[llm.api_types]`。
    pub fn new(api_types: LlmApiTypes) -> Self {
        Self { cache: Mutex::new(HashMap::new()), fixed: None, api_types }
    }

    /// 固定模式：任何用户的任何流水线都拿到同一个客户端。
    pub fn fixed(client: Arc<LlmClient>) -> Self {
        Self {
            cache: Mutex::new(HashMap::new()),
            fixed: Some(client),
            api_types: LlmApiTypes::default(),
        }
    }

    /// 为 `user_id` 跑 `pipeline` 组装全部槽位的客户端。
    ///
    /// 任一槽位未装载、provider 已被删或配置损坏都会报错，错误信息直接面向用户（任务会标 FAILED，接口会回 400）。
    pub async fn resolve(
        &self,
        db: &DatabaseConnection,
        user_id: &str,
        pipeline: &dyn TranslationPipeline,
    ) -> Result<LlmSlots> {
        if let Some(client) = &self.fixed {
            return Ok(LlmSlots::uniform(Arc::clone(client)));
        }

        let bindings = B::Entity::find()
            .filter(B::Column::UserId.eq(user_id))
            .filter(B::Column::PipelineName.eq(pipeline.name()))
            .all(db)
            .await
            .context("加载流水线装载关系失败")?;
        let by_slot: HashMap<String, B::Model> =
            bindings.into_iter().map(|b| (b.slot.clone(), b)).collect();

        let mut pairs = Vec::with_capacity(pipeline.llm_slots().len());
        for slot in pipeline.llm_slots() {
            let binding = by_slot.get(slot.key).ok_or_else(|| {
                anyhow!("流水线「{}」的槽位「{}」尚未装载 LLM provider，请到设置页完成装载", pipeline.name(), slot.label)
            })?;
            let row = P::Entity::find_by_id(&binding.provider_id)
                .one(db)
                .await
                .context("加载 LLM provider 失败")?
                .filter(|p| p.user_id == user_id)
                .ok_or_else(|| {
                    anyhow!("流水线「{}」的槽位「{}」装载的 provider 已不存在，请到设置页重新装载", pipeline.name(), slot.label)
                })?;
            let cfg = common::user_llm::provider_config_from_row(&row)?;
            cfg.validate()?;
            if !self.api_types.is_enabled(cfg.kind) {
                anyhow::bail!(
                    "流水线「{}」的槽位「{}」装载的 provider「{}」接口类型为 {}，该类型已在配置 [llm.api_types] 中关闭，请到设置页换用其他 provider",
                    pipeline.name(),
                    slot.label,
                    row.name,
                    cfg.kind.as_str()
                );
            }
            let model = binding.model.clone().unwrap_or_else(|| cfg.default_model.clone());
            let client = self.client_for(&row, cfg, &model).await;
            pairs.push((slot.key.to_string(), client));
        }
        Ok(LlmSlots::from_pairs(pairs))
    }

    async fn client_for(&self, row: &P::Model, cfg: LlmProviderConfig, model: &str) -> Arc<LlmClient> {
        let key = (row.id.clone(), row.updated_at, model.to_string());
        if let Some(cached) = self.cache.lock().await.get(&key) {
            return Arc::clone(cached);
        }
        let client = Arc::new(LlmClient::with_provider(cfg, model));
        self.cache.lock().await.insert(key, Arc::clone(&client));
        client
    }
}
