use moka::future::Cache;
use sqlx::SqlitePool;
use std::time::Duration;

use super::models::{CacheKey, TranslationSegment};

#[derive(Clone)]
pub struct TranslationCache {
    l1: Cache<String, String>,
    pool: SqlitePool,
}

impl TranslationCache {
    pub fn new(pool: SqlitePool, capacity: usize, ttl_seconds: u64) -> Self {
        let l1 = Cache::builder()
            .max_capacity(capacity as u64)
            .time_to_live(Duration::from_secs(ttl_seconds))
            .build();
        Self { l1, pool }
    }

    pub async fn get(&self, key: &CacheKey) -> Option<String> {
        let hash = key.compute_hash();
        if let Some(text) = self.l1.get(&hash).await {
            return Some(text);
        }
        let segment = sqlx::query_as::<_, TranslationSegment>(
            "SELECT * FROM translation_segments WHERE cache_key = ? AND status = 'ready'",
        )
        .bind(&hash)
        .fetch_optional(&self.pool)
        .await
        .ok()??;

        self.l1.insert(hash, segment.translated_text.clone()).await;
        Some(segment.translated_text)
    }

    pub async fn put(
        &self,
        key: &CacheKey,
        user_id: &str,
        translated_text: String,
    ) -> Result<(), sqlx::Error> {
        let hash = key.compute_hash();
        self.l1.insert(hash.clone(), translated_text.clone()).await;

        let id = format!("ts_{}", uuid::Uuid::now_v7());
        let now = chrono::Utc::now().timestamp();

        sqlx::query(
            "INSERT INTO translation_segments
             (id, user_id, novel_id, chapter_or_page_id, range_start, range_end,
              direction, model_provider, model_name, prompt_version, glossary_version,
              source_text_hash, translated_text, cache_key, status, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'ready', ?)
             ON CONFLICT(cache_key) DO UPDATE SET
                translated_text = excluded.translated_text,
                status = 'ready',
                prompt_version = excluded.prompt_version,
                glossary_version = excluded.glossary_version",
        )
        .bind(&id)
        .bind(user_id)
        .bind(&key.novel_id)
        .bind(&key.chapter_or_page_id)
        .bind(key.range_start)
        .bind(key.range_end)
        .bind(&key.direction)
        .bind(&key.model_provider)
        .bind(&key.model_name)
        .bind(key.prompt_version)
        .bind(key.glossary_version)
        .bind(&key.source_text_hash)
        .bind(&translated_text)
        .bind(&hash)
        .bind(now)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn invalidate(&self, key: &CacheKey) -> Result<(), sqlx::Error> {
        let hash = key.compute_hash();
        self.l1.invalidate(&hash).await;
        sqlx::query("UPDATE translation_segments SET status = 'invalidated' WHERE cache_key = ?")
            .bind(&hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn invalidate_by_novel(&self, novel_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE translation_segments SET status = 'invalidated' WHERE novel_id = ? AND status = 'ready'",
        )
        .bind(novel_id)
        .execute(&self.pool)
        .await?;

        self.l1.invalidate_all();
        Ok(())
    }

    pub async fn invalidate_segment(
        &self,
        novel_id: &str,
        chapter_or_page_id: &str,
        range_start: i64,
        range_end: i64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE translation_segments SET status = 'invalidated'
             WHERE novel_id = ? AND chapter_or_page_id = ? AND range_start = ? AND range_end = ? AND status = 'ready'",
        )
        .bind(novel_id)
        .bind(chapter_or_page_id)
        .bind(range_start)
        .bind(range_end)
        .execute(&self.pool)
        .await?;

        self.l1.invalidate_all();
        Ok(())
    }
}
