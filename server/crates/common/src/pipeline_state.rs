use sea_orm::{
    ActiveValue::{NotSet, Set},
    ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QuerySelect,
    sea_query::OnConflict,
};
use serde::{Serialize, de::DeserializeOwned};

use crate::entities::pipeline_states;
use crate::error::{AppError, AppResult};

/// 多流水线私有中间态隔离存储访问器。
///
/// 通过 `(novel_id, pipeline_name, scope_type, scope_id, state_key)` 复合唯一键
/// 实现各流水线私有状态的读写隔离与原子覆盖写入。
pub struct PipelineStateStore;

impl PipelineStateStore {
    pub async fn get_json<T: DeserializeOwned>(
        db: &DatabaseConnection,
        novel_id: &str,
        pipeline_name: &str,
        scope_type: &str,
        scope_id: &str,
        state_key: &str,
    ) -> AppResult<Option<T>> {
        let row = pipeline_states::Entity::find()
            .filter(pipeline_states::Column::NovelId.eq(novel_id))
            .filter(pipeline_states::Column::PipelineName.eq(pipeline_name))
            .filter(pipeline_states::Column::ScopeType.eq(scope_type))
            .filter(pipeline_states::Column::ScopeId.eq(scope_id))
            .filter(pipeline_states::Column::StateKey.eq(state_key))
            .one(db)
            .await?;

        let Some(row) = row else {
            return Ok(None);
        };

        let parsed = serde_json::from_str::<T>(&row.payload_json).map_err(|err| {
            AppError::Internal(anyhow::anyhow!(
                "failed to deserialize pipeline_state (novel_id={novel_id}, pipeline_name={pipeline_name}, scope_type={scope_type}, scope_id={scope_id}, state_key={state_key}): {err}"
            ))
        })?;
        Ok(Some(parsed))
    }

    pub async fn put_json<T: Serialize>(
        db: &DatabaseConnection,
        novel_id: &str,
        pipeline_name: &str,
        scope_type: &str,
        scope_id: &str,
        state_key: &str,
        value: &T,
    ) -> AppResult<()> {
        let payload_json = serde_json::to_string(value).map_err(|err| {
            AppError::Internal(anyhow::anyhow!(
                "failed to serialize pipeline_state (novel_id={novel_id}, pipeline_name={pipeline_name}, scope_type={scope_type}, scope_id={scope_id}, state_key={state_key}): {err}"
            ))
        })?;
        let now = chrono::Utc::now().timestamp();

        let model = pipeline_states::ActiveModel {
            id: NotSet,
            novel_id: Set(novel_id.to_owned()),
            pipeline_name: Set(pipeline_name.to_owned()),
            scope_type: Set(scope_type.to_owned()),
            scope_id: Set(scope_id.to_owned()),
            state_key: Set(state_key.to_owned()),
            payload_json: Set(payload_json),
            updated_at: Set(now),
        };

        pipeline_states::Entity::insert(model)
            .on_conflict(
                OnConflict::columns([
                    pipeline_states::Column::NovelId,
                    pipeline_states::Column::PipelineName,
                    pipeline_states::Column::ScopeType,
                    pipeline_states::Column::ScopeId,
                    pipeline_states::Column::StateKey,
                ])
                .update_columns([
                    pipeline_states::Column::PayloadJson,
                    pipeline_states::Column::UpdatedAt,
                ])
                .to_owned(),
            )
            .exec(db)
            .await?;

        Ok(())
    }

    pub async fn delete_by_novel(db: &DatabaseConnection, novel_id: &str) -> AppResult<u64> {
        let res = pipeline_states::Entity::delete_many()
            .filter(pipeline_states::Column::NovelId.eq(novel_id))
            .exec(db)
            .await?;
        Ok(res.rows_affected)
    }

    pub async fn delete_by_pipeline(
        db: &DatabaseConnection,
        novel_id: &str,
        pipeline_name: &str,
    ) -> AppResult<u64> {
        let res = pipeline_states::Entity::delete_many()
            .filter(pipeline_states::Column::NovelId.eq(novel_id))
            .filter(pipeline_states::Column::PipelineName.eq(pipeline_name))
            .exec(db)
            .await?;
        Ok(res.rows_affected)
    }

    /// 删除单个状态行（按完整的五元组唯一键），供流水线在某个作用域结算后回收自己的状态。
    pub async fn delete_one(
        db: &DatabaseConnection,
        novel_id: &str,
        pipeline_name: &str,
        scope_type: &str,
        scope_id: &str,
        state_key: &str,
    ) -> AppResult<u64> {
        let res = pipeline_states::Entity::delete_many()
            .filter(pipeline_states::Column::NovelId.eq(novel_id))
            .filter(pipeline_states::Column::PipelineName.eq(pipeline_name))
            .filter(pipeline_states::Column::ScopeType.eq(scope_type))
            .filter(pipeline_states::Column::ScopeId.eq(scope_id))
            .filter(pipeline_states::Column::StateKey.eq(state_key))
            .exec(db)
            .await?;
        Ok(res.rows_affected)
    }

    /// 列出某小说、某流水线、某作用域类型与状态键下已有状态的作用域 id（顺序不定）。
    pub async fn list_scope_ids(
        db: &DatabaseConnection,
        novel_id: &str,
        pipeline_name: &str,
        scope_type: &str,
        state_key: &str,
    ) -> AppResult<Vec<String>> {
        pipeline_states::Entity::find()
            .filter(pipeline_states::Column::NovelId.eq(novel_id))
            .filter(pipeline_states::Column::PipelineName.eq(pipeline_name))
            .filter(pipeline_states::Column::ScopeType.eq(scope_type))
            .filter(pipeline_states::Column::StateKey.eq(state_key))
            .select_only()
            .column(pipeline_states::Column::ScopeId)
            .into_tuple::<String>()
            .all(db)
            .await
            .map_err(AppError::from)
    }

    /// 删除同一范围内属于这些作用域的状态行，供流水线回收已结算作用域的残留状态。
    pub async fn delete_scopes(
        db: &DatabaseConnection,
        novel_id: &str,
        pipeline_name: &str,
        scope_type: &str,
        state_key: &str,
        scope_ids: &[String],
    ) -> AppResult<u64> {
        if scope_ids.is_empty() {
            return Ok(0);
        }
        let res = pipeline_states::Entity::delete_many()
            .filter(pipeline_states::Column::NovelId.eq(novel_id))
            .filter(pipeline_states::Column::PipelineName.eq(pipeline_name))
            .filter(pipeline_states::Column::ScopeType.eq(scope_type))
            .filter(pipeline_states::Column::StateKey.eq(state_key))
            .filter(pipeline_states::Column::ScopeId.is_in(scope_ids.to_vec()))
            .exec(db)
            .await?;
        Ok(res.rows_affected)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use sea_orm::{
        ActiveModelTrait, ActiveValue::NotSet, ActiveValue::Set, ColumnTrait, ConnectionTrait,
        DatabaseBackend, DatabaseConnection, EntityTrait, QueryFilter, Statement,
    };
    use serde::{Deserialize, Serialize};

    use super::PipelineStateStore;
    use crate::constants::{chapter_kind, chapter_status};
    use crate::db;
    use crate::entities::{chapters, pipeline_states, translation_jobs};
    use crate::error::AppError;

    struct TempDb {
        db: Option<DatabaseConnection>,
        path: PathBuf,
    }

    impl TempDb {
        async fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::SeqCst);
            let pid = std::process::id();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time after unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "elab_pipeline_state_test_{pid}_{nanos}_{seq}.db"
            ));
            let url = format!("sqlite:{}?mode=rwc", path.display());
            let db = db::init_db(&url).await.expect("init_db failed");
            Self { db: Some(db), path }
        }

        fn conn(&self) -> &DatabaseConnection {
            self.db.as_ref().expect("temp db connection active")
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            drop(self.db.take());
            let base = self.path.to_string_lossy();
            let _ = std::fs::remove_file(&self.path);
            let _ = std::fs::remove_file(format!("{base}-wal"));
            let _ = std::fs::remove_file(format!("{base}-shm"));
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct SampleState {
        step: u32,
        items: Vec<String>,
    }

    #[tokio::test]
    async fn put_upsert_get_and_delete_by_novel() {
        let tmp = TempDb::new().await;
        let db = tmp.conn();

        // Missing key returns None
        let missing: Option<SampleState> =
            PipelineStateStore::get_json(db, "n1", "pipe_a", "chapter", "ch_1", "items")
                .await
                .unwrap();
        assert_eq!(missing, None);

        // Initial insert
        let v1 = SampleState {
            step: 1,
            items: vec!["alpha".into()],
        };
        PipelineStateStore::put_json(db, "n1", "pipe_a", "chapter", "ch_1", "items", &v1)
            .await
            .unwrap();
        let loaded_v1: Option<SampleState> =
            PipelineStateStore::get_json(db, "n1", "pipe_a", "chapter", "ch_1", "items")
                .await
                .unwrap();
        assert_eq!(loaded_v1, Some(v1));

        // Rewind updated_at to verify upsert refreshes both payload_json and updated_at
        db.execute(Statement::from_string(
            DatabaseBackend::Sqlite,
            "UPDATE pipeline_states SET updated_at = 1000 \
             WHERE novel_id = 'n1' AND pipeline_name = 'pipe_a' AND scope_type = 'chapter' \
               AND scope_id = 'ch_1' AND state_key = 'items'",
        ))
        .await
        .unwrap();

        // Upsert on the same composite unique key replaces payload without creating duplicate rows
        let v2 = SampleState {
            step: 2,
            items: vec!["alpha".into(), "beta".into()],
        };
        PipelineStateStore::put_json(db, "n1", "pipe_a", "chapter", "ch_1", "items", &v2)
            .await
            .unwrap();
        let loaded_v2: Option<SampleState> =
            PipelineStateStore::get_json(db, "n1", "pipe_a", "chapter", "ch_1", "items")
                .await
                .unwrap();
        assert_eq!(loaded_v2, Some(v2.clone()));

        let rows_same_key = pipeline_states::Entity::find()
            .filter(pipeline_states::Column::NovelId.eq("n1"))
            .filter(pipeline_states::Column::PipelineName.eq("pipe_a"))
            .filter(pipeline_states::Column::ScopeType.eq("chapter"))
            .filter(pipeline_states::Column::ScopeId.eq("ch_1"))
            .filter(pipeline_states::Column::StateKey.eq("items"))
            .all(db)
            .await
            .unwrap();
        assert_eq!(rows_same_key.len(), 1);
        assert!(
            rows_same_key[0].updated_at > 1000,
            "upsert should refresh updated_at, got {}",
            rows_same_key[0].updated_at
        );

        // Isolation across pipeline_name, scope_type, scope_id, state_key, and novel_id
        let other_pipe = SampleState {
            step: 10,
            items: vec!["pipe_b".into()],
        };
        let other_scope_type = SampleState {
            step: 20,
            items: vec!["novel_scope".into()],
        };
        let other_scope_id = SampleState {
            step: 30,
            items: vec!["ch_2".into()],
        };
        let other_state_key = SampleState {
            step: 40,
            items: vec!["warnings".into()],
        };
        let other_novel = SampleState {
            step: 50,
            items: vec!["n2".into()],
        };

        PipelineStateStore::put_json(db, "n1", "pipe_b", "chapter", "ch_1", "items", &other_pipe)
            .await
            .unwrap();
        PipelineStateStore::put_json(
            db,
            "n1",
            "pipe_a",
            "novel",
            "ch_1",
            "items",
            &other_scope_type,
        )
        .await
        .unwrap();
        PipelineStateStore::put_json(
            db,
            "n1",
            "pipe_a",
            "chapter",
            "ch_2",
            "items",
            &other_scope_id,
        )
        .await
        .unwrap();
        PipelineStateStore::put_json(
            db,
            "n1",
            "pipe_a",
            "chapter",
            "ch_1",
            "warnings",
            &other_state_key,
        )
        .await
        .unwrap();
        PipelineStateStore::put_json(
            db,
            "n2",
            "pipe_a",
            "chapter",
            "ch_1",
            "items",
            &other_novel,
        )
        .await
        .unwrap();

        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_a", "chapter", "ch_1", "items"
            )
            .await
            .unwrap(),
            Some(v2)
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_b", "chapter", "ch_1", "items"
            )
            .await
            .unwrap(),
            Some(other_pipe)
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_a", "novel", "ch_1", "items"
            )
            .await
            .unwrap(),
            Some(other_scope_type)
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_a", "chapter", "ch_2", "items"
            )
            .await
            .unwrap(),
            Some(other_scope_id)
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_a", "chapter", "ch_1", "warnings"
            )
            .await
            .unwrap(),
            Some(other_state_key)
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n2", "pipe_a", "chapter", "ch_1", "items"
            )
            .await
            .unwrap(),
            Some(other_novel.clone())
        );

        // delete_by_novel deletes all 5 rows for n1, leaving n2 untouched
        let deleted = PipelineStateStore::delete_by_novel(db, "n1").await.unwrap();
        assert_eq!(deleted, 5);

        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_a", "chapter", "ch_1", "items"
            )
            .await
            .unwrap(),
            None
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_b", "chapter", "ch_1", "items"
            )
            .await
            .unwrap(),
            None
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n2", "pipe_a", "chapter", "ch_1", "items"
            )
            .await
            .unwrap(),
            Some(other_novel)
        );
    }

    #[tokio::test]
    async fn delete_by_pipeline_isolates_novel_and_pipeline() {
        let tmp = TempDb::new().await;
        let db = tmp.conn();

        let payload = SampleState {
            step: 1,
            items: vec!["x".into()],
        };
        PipelineStateStore::put_json(db, "n1", "pipe_a", "chapter", "ch_1", "items", &payload)
            .await
            .unwrap();
        PipelineStateStore::put_json(db, "n1", "pipe_a", "novel", "n1", "glossary", &payload)
            .await
            .unwrap();
        PipelineStateStore::put_json(db, "n1", "pipe_b", "chapter", "ch_1", "items", &payload)
            .await
            .unwrap();
        PipelineStateStore::put_json(db, "n2", "pipe_a", "chapter", "ch_1", "items", &payload)
            .await
            .unwrap();

        let deleted = PipelineStateStore::delete_by_pipeline(db, "n1", "pipe_a")
            .await
            .unwrap();
        assert_eq!(deleted, 2);

        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_a", "chapter", "ch_1", "items"
            )
            .await
            .unwrap(),
            None
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_b", "chapter", "ch_1", "items"
            )
            .await
            .unwrap(),
            Some(payload.clone())
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n2", "pipe_a", "chapter", "ch_1", "items"
            )
            .await
            .unwrap(),
            Some(payload)
        );
    }

    #[tokio::test]
    async fn delete_one_removes_only_the_exact_state_key() {
        let tmp = TempDb::new().await;
        let db = tmp.conn();

        let payload = SampleState {
            step: 1,
            items: vec!["x".into()],
        };
        PipelineStateStore::put_json(db, "n1", "pipe_a", "chapter", "ch_1", "items", &payload)
            .await
            .unwrap();
        PipelineStateStore::put_json(db, "n1", "pipe_a", "chapter", "ch_1", "warnings", &payload)
            .await
            .unwrap();
        PipelineStateStore::put_json(db, "n1", "pipe_a", "chapter", "ch_2", "items", &payload)
            .await
            .unwrap();
        PipelineStateStore::put_json(db, "n1", "pipe_b", "chapter", "ch_1", "items", &payload)
            .await
            .unwrap();

        let deleted =
            PipelineStateStore::delete_one(db, "n1", "pipe_a", "chapter", "ch_1", "items")
                .await
                .unwrap();
        assert_eq!(deleted, 1);

        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_a", "chapter", "ch_1", "items"
            )
            .await
            .unwrap(),
            None
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_a", "chapter", "ch_1", "warnings"
            )
            .await
            .unwrap(),
            Some(payload.clone())
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_a", "chapter", "ch_2", "items"
            )
            .await
            .unwrap(),
            Some(payload.clone())
        );
        assert_eq!(
            PipelineStateStore::get_json::<SampleState>(
                db, "n1", "pipe_b", "chapter", "ch_1", "items"
            )
            .await
            .unwrap(),
            Some(payload)
        );

        // 键不存在（或已删除）时安全返回 0
        let deleted_again =
            PipelineStateStore::delete_one(db, "n1", "pipe_a", "chapter", "ch_1", "items")
                .await
                .unwrap();
        assert_eq!(deleted_again, 0);
    }

    #[tokio::test]
    async fn list_scope_ids_and_delete_scopes_stay_within_their_range() {
        let tmp = TempDb::new().await;
        let db = tmp.conn();
        let payload = SampleState {
            step: 1,
            items: vec!["x".into()],
        };
        for (novel, pipe, scope_type, scope_id, key) in [
            ("n1", "pipe_a", "chapter", "ch_1", "items"),
            ("n1", "pipe_a", "chapter", "ch_2", "items"),
            ("n1", "pipe_a", "chapter", "ch_3", "items"),
            ("n1", "pipe_a", "chapter", "ch_1", "warnings"),
            ("n1", "pipe_a", "novel", "n1", "items"),
            ("n1", "pipe_b", "chapter", "ch_9", "items"),
            ("n2", "pipe_a", "chapter", "ch_8", "items"),
        ] {
            PipelineStateStore::put_json(db, novel, pipe, scope_type, scope_id, key, &payload)
                .await
                .unwrap();
        }

        let mut listed = PipelineStateStore::list_scope_ids(db, "n1", "pipe_a", "chapter", "items")
            .await
            .unwrap();
        listed.sort();
        assert_eq!(listed, vec!["ch_1", "ch_2", "ch_3"], "只列出同一五元组范围内的作用域");
        assert!(
            PipelineStateStore::list_scope_ids(db, "n_none", "pipe_a", "chapter", "items")
                .await
                .unwrap()
                .is_empty()
        );

        assert_eq!(
            PipelineStateStore::delete_scopes(db, "n1", "pipe_a", "chapter", "items", &[])
                .await
                .unwrap(),
            0,
            "空列表不发删除"
        );
        let deleted = PipelineStateStore::delete_scopes(
            db,
            "n1",
            "pipe_a",
            "chapter",
            "items",
            &["ch_2".to_owned(), "ch_3".to_owned(), "ch_missing".to_owned()],
        )
        .await
        .unwrap();
        assert_eq!(deleted, 2, "不存在的作用域不计入");

        let remaining = PipelineStateStore::list_scope_ids(db, "n1", "pipe_a", "chapter", "items")
            .await
            .unwrap();
        assert_eq!(remaining, vec!["ch_1"]);
        // 相邻范围不受影响
        for (novel, pipe, scope_type, scope_id, key) in [
            ("n1", "pipe_a", "chapter", "ch_1", "warnings"),
            ("n1", "pipe_a", "novel", "n1", "items"),
            ("n1", "pipe_b", "chapter", "ch_9", "items"),
            ("n2", "pipe_a", "chapter", "ch_8", "items"),
        ] {
            assert_eq!(
                PipelineStateStore::get_json::<SampleState>(db, novel, pipe, scope_type, scope_id, key)
                    .await
                    .unwrap(),
                Some(payload.clone()),
                "{novel}/{pipe}/{scope_type}/{scope_id}/{key} 应保留"
            );
        }
    }

    #[tokio::test]
    async fn get_json_returns_internal_error_on_corrupt_payload() {
        let tmp = TempDb::new().await;
        let db = tmp.conn();

        pipeline_states::ActiveModel {
            id: NotSet,
            novel_id: Set("n_bad".into()),
            pipeline_name: Set("pipe_a".into()),
            scope_type: Set("chapter".into()),
            scope_id: Set("ch_1".into()),
            state_key: Set("items".into()),
            payload_json: Set("{corrupt json".into()),
            updated_at: Set(1_700_000_000),
        }
        .insert(db)
        .await
        .unwrap();

        let err = PipelineStateStore::get_json::<SampleState>(
            db, "n_bad", "pipe_a", "chapter", "ch_1", "items",
        )
        .await
        .expect_err("corrupt json must fail");
        assert!(
            matches!(err, AppError::Internal(_)),
            "expected AppError::Internal, got {err:?}"
        );
    }

    #[tokio::test]
    async fn migration_applies_new_columns_with_defaults_on_chapters_and_jobs() {
        let tmp = TempDb::new().await;
        let db = tmp.conn();

        // Insert a legacy chapter row omitting the 4 new columns
        db.execute(Statement::from_string(
            DatabaseBackend::Sqlite,
            "INSERT INTO chapters (id, novel_id, idx, title, source_text, normalized_text, source_text_scalar_count) \
             VALUES ('ch_legacy', 'n_legacy', 0, 'Legacy Title', 'src', 'norm', 4)",
        ))
        .await
        .unwrap();

        let ch = chapters::Entity::find_by_id("ch_legacy")
            .one(db)
            .await
            .unwrap()
            .expect("legacy chapter should load via SeaORM");
        assert_eq!(ch.chapter_kind, chapter_kind::STORY);
        assert_eq!(ch.chapter_kind, "story");
        assert_eq!(ch.translated_title, None);
        assert_eq!(ch.source_doc_json, "");
        assert_eq!(ch.translation_doc_json, "");
        assert_eq!(ch.translation_status, chapter_status::NO_TRANSLATE);

        // Insert a legacy translation_jobs row omitting the 4 new columns
        db.execute(Statement::from_string(
            DatabaseBackend::Sqlite,
            "INSERT INTO translation_jobs (id, user_id, novel_id, status, job_kind, checkpoint_json) \
             VALUES ('job_legacy', 'u_legacy', 'n_legacy', 'queued', 'premium', '')",
        ))
        .await
        .unwrap();

        let job = translation_jobs::Entity::find_by_id("job_legacy")
            .one(db)
            .await
            .unwrap()
            .expect("legacy job should load via SeaORM");
        assert_eq!(job.pipeline_name, "bootstrap_qa");
        assert_eq!(job.progress_total, 0);
        assert_eq!(job.progress_done, 0);
        assert_eq!(job.progress_unit, "block");

        // Verify newly added constants
        assert_eq!(chapter_status::SKIPPED, "skipped");
        assert_eq!(chapter_kind::STORY, "story");
        assert_eq!(chapter_kind::ILLUSTRATION, "illustration");
        assert_eq!(chapter_kind::META, "meta");
    }
}
