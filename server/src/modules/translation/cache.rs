use moka::future::Cache;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait,
    QueryFilter,
};
use sea_orm::sea_query::{Expr, OnConflict};
use std::time::Duration;

use crate::entities;
use super::models::CacheKey;

#[derive(Clone)]
pub struct TranslationCache {
    l1: Option<Cache<String, String>>,
    db: DatabaseConnection,
}

impl TranslationCache {
    pub fn new(db: DatabaseConnection, enabled: bool, capacity: usize, ttl_seconds: u64) -> Self {
        let l1 = if enabled {
            Some(
                Cache::builder()
                    .max_capacity(capacity as u64)
                    .time_to_live(Duration::from_secs(ttl_seconds))
                    .build(),
            )
        } else {
            None
        };
        Self { l1, db }
    }

    pub async fn get(&self, key: &CacheKey) -> Option<String> {
        let hash = key.compute_hash();
        if let Some(ref l1) = self.l1 {
            if let Some(text) = l1.get(&hash).await {
                return Some(text);
            }
        }
        let model = entities::translation_segments::Entity::find()
            .filter(entities::translation_segments::Column::CacheKey.eq(&hash))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .one(&self.db)
            .await
            .ok()??;

        if let Some(ref l1) = self.l1 {
            l1.insert(hash, model.translated_text.clone()).await;
        }
        Some(model.translated_text)
    }

    pub async fn put(
        &self,
        key: &CacheKey,
        user_id: &str,
        novel_id: &str,
        model_provider: &str,
        model_name: &str,
        glossary_version: i64,
        translated_text: String,
    ) -> Result<(), sea_orm::DbErr> {
        let hash = key.compute_hash();
        if let Some(ref l1) = self.l1 {
            l1.insert(hash.clone(), translated_text.clone()).await;
        }

        let now = chrono::Utc::now().timestamp();
        let segment = entities::translation_segments::ActiveModel {
            id: Set(format!("ts_{}", uuid::Uuid::now_v7())),
            user_id: Set(user_id.to_string()),
            section_id: Set(key.section_id.clone()),
            novel_id: Set(novel_id.to_string()),
            direction: Set(key.direction.clone()),
            model_provider: Set(model_provider.to_string()),
            model_name: Set(model_name.to_string()),
            prompt_version: Set(key.prompt_version),
            glossary_version: Set(glossary_version),
            source_text_hash: Set(key.source_text_hash.clone()),
            translated_text: Set(translated_text),
            cache_key: Set(hash),
            status: Set("ready".to_string()),
            created_at: Set(now),
        };

        entities::translation_segments::Entity::insert(segment)
            .on_conflict(
                OnConflict::column(entities::translation_segments::Column::CacheKey)
                    .update_columns([
                        entities::translation_segments::Column::TranslatedText,
                        entities::translation_segments::Column::Status,
                        entities::translation_segments::Column::PromptVersion,
                        entities::translation_segments::Column::GlossaryVersion,
                        entities::translation_segments::Column::ModelProvider,
                        entities::translation_segments::Column::ModelName,
                    ])
                    .to_owned(),
            )
            .exec(&self.db)
            .await?;

        Ok(())
    }

    pub async fn invalidate(&self, key: &CacheKey) -> Result<(), sea_orm::DbErr> {
        let hash = key.compute_hash();
        if let Some(ref l1) = self.l1 {
            l1.invalidate(&hash).await;
        }
        entities::translation_segments::Entity::update_many()
            .col_expr(
                entities::translation_segments::Column::Status,
                Expr::value("invalidated"),
            )
            .filter(entities::translation_segments::Column::CacheKey.eq(&hash))
            .exec(&self.db)
            .await?;
        Ok(())
    }

    pub async fn invalidate_by_section(&self, section_id: &str) -> Result<(), sea_orm::DbErr> {
        entities::translation_segments::Entity::update_many()
            .col_expr(
                entities::translation_segments::Column::Status,
                Expr::value("invalidated"),
            )
            .filter(entities::translation_segments::Column::SectionId.eq(section_id))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .exec(&self.db)
            .await?;
        if let Some(ref l1) = self.l1 {
            l1.invalidate_all();
        }
        Ok(())
    }

    pub async fn invalidate_by_novel(&self, novel_id: &str) -> Result<(), sea_orm::DbErr> {
        entities::translation_segments::Entity::update_many()
            .col_expr(
                entities::translation_segments::Column::Status,
                Expr::value("invalidated"),
            )
            .filter(entities::translation_segments::Column::NovelId.eq(novel_id))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .exec(&self.db)
            .await?;
        if let Some(ref l1) = self.l1 {
            l1.invalidate_all();
        }
        Ok(())
    }
}
