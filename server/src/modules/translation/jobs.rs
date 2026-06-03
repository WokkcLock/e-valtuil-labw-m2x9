use std::collections::{HashMap, HashSet, VecDeque};

use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::entities;
use crate::modules::translation::translate_impl::{TranslatorConfig, create_default_translator};
use crate::modules::translation::cache::TranslationCache;
use crate::modules::translation::models::CacheKey;
use crate::modules::translation::providers::build_provider;
use crate::modules::translation::events::{EventBus, TranslationEvent, TranslationEventKind};
use crate::modules::translation::rate_limiter::SharedLlmRateLimiter;
use crate::modules::translation::service::{compute_glossary_version, compute_source_hash, PROMPT_VERSION};

/// Number of jobs to prefetch from DB per batch.
const JOB_BATCH_SIZE: usize = 10;

// ---------------------------------------------------------------------------
// JobQueue — in-memory buffer of pre-claimed translation jobs
// ---------------------------------------------------------------------------

/// Batch-prefetched job buffer. Workers claim jobs from this buffer
/// via [`claim_next`] instead of querying the database on every poll cycle.
///
/// Claim flow (two ORM queries, no raw SQL):
/// 1. `SELECT` queued jobs ordered by creation time, limited by batch size
/// 2. `UPDATE ... SET status='running' WHERE id IN (…) AND status='queued'`
/// 3. Re-`SELECT` only successfully claimed rows → push into buffer
pub struct JobQueue {
    jobs: Mutex<VecDeque<entities::translation_jobs::Model>>,
    batch_size: usize,
}

impl JobQueue {
    pub fn new(batch_size: usize) -> Self {
        Self {
            jobs: Mutex::new(VecDeque::new()),
            batch_size: batch_size.max(1),
        }
    }

    /// Fetch queued jobs from DB and claim them in batch.
    async fn refill(&self, db: &DatabaseConnection) -> Result<usize, sea_orm::DbErr> {
        // Step 1: fetch candidate jobs
        let candidates = entities::translation_jobs::Entity::find()
            .filter(entities::translation_jobs::Column::Status.is_in(["queued", "retrying"]))
            .order_by_asc(entities::translation_jobs::Column::CreatedAt)
            .limit(Some(self.batch_size as u64))
            .all(db)
            .await?;

        if candidates.is_empty() {
            return Ok(0);
        }

        let ids: Vec<String> = candidates.iter().map(|j| j.id.clone()).collect();
        let now = chrono::Utc::now().timestamp();

        // Step 2: atomically claim (status guard prevents double-claim)
        let result = entities::translation_jobs::Entity::update_many()
            .col_expr(
                entities::translation_jobs::Column::Status,
                Expr::value("running"),
            )
            .col_expr(
                entities::translation_jobs::Column::UpdatedAt,
                Expr::value(now),
            )
            .filter(entities::translation_jobs::Column::Id.is_in(&ids))
            .filter(entities::translation_jobs::Column::Status.is_in(["queued", "retrying"]))
            .exec(db)
            .await?;

        let claimed_count = result.rows_affected as usize;
        if claimed_count == 0 {
            return Ok(0);
        }

        // Step 3: re-query only successfully claimed jobs
        let claimed = entities::translation_jobs::Entity::find()
            .filter(entities::translation_jobs::Column::Id.is_in(&ids))
            .filter(entities::translation_jobs::Column::Status.eq("running"))
            .order_by_asc(entities::translation_jobs::Column::CreatedAt)
            .all(db)
            .await?;

        let mut jobs = self.jobs.lock().await;
        for job in claimed {
            jobs.push_back(job);
        }

        tracing::debug!(
            claimed = claimed_count,
            buffered = jobs.len(),
            "job queue refilled"
        );
        Ok(claimed_count)
    }

    /// Take the next job from the queue. Refills from DB if empty.
    pub async fn claim_next(
        &self,
        db: &DatabaseConnection,
    ) -> Result<Option<entities::translation_jobs::Model>, sea_orm::DbErr> {
        // Fast path: take from buffer
        {
            let mut jobs = self.jobs.lock().await;
            if let Some(job) = jobs.pop_front() {
                return Ok(Some(job));
            }
        }

        // Slow path: refill then take
        self.refill(db).await?;
        let mut jobs = self.jobs.lock().await;
        Ok(jobs.pop_front())
    }
}

// ---------------------------------------------------------------------------
// Worker
// ---------------------------------------------------------------------------

pub async fn run_worker(
    db: DatabaseConnection,
    cache: TranslationCache,
    config: Config,
    llm_limiter: SharedLlmRateLimiter,
    cancel: CancellationToken,
    event_bus: EventBus,
) {
    tracing::info!("translation worker started");

    // 启动时恢复上次异常退出遗留的 running job（Ctrl-C 等场景）
    recover_running_jobs(&db).await;

    let queue = JobQueue::new(JOB_BATCH_SIZE);

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                tracing::info!("translation worker shutting down, recovering running jobs");
                recover_running_jobs(&db).await;
                break;
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                if let Err(e) = poll_and_execute(&db, &cache, &config, &llm_limiter, &queue, &event_bus).await {
                    tracing::error!("worker poll error: {:?}", e);
                }
            }
        }
    }
}

async fn poll_and_execute(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    config: &Config,
    llm_limiter: &SharedLlmRateLimiter,
    queue: &JobQueue,
    event_bus: &EventBus,
) -> Result<(), sea_orm::DbErr> {
    let job = match queue.claim_next(db).await? {
        Some(j) => j,
        None => return Ok(()),
    };

    tracing::info!(
        "worker claimed job {} (kind={}) for novel {}",
        job.id,
        job.job_kind,
        job.novel_id
    );

    // Parse workset
    let target_ids: Vec<String> = match serde_json::from_str(&job.workset_json) {
        Ok(ids) => ids,
        Err(e) => {
            tracing::error!(job = %job.id, "invalid workset_json: {:?}", e);
            finish_job(
                db,
                &job.id,
                "failed",
                0,
                Some(&format!("invalid workset_json: {}", e)),
                Some("invalid_workset_json"),
            )
            .await?;
            return Ok(());
        }
    };

    if target_ids.is_empty() {
        finish_job(db, &job.id, "done", 0, None, None).await?;
        return Ok(());
    }

    // Resolve source language
    let source_lang = match entities::novels::Entity::find_by_id(&job.novel_id)
        .one(db)
        .await?
    {
        Some(novel) => novel
            .source_language
            .unwrap_or_else(|| "auto-detect".to_string()),
        None => "auto-detect".to_string(),
    };

    let max_concurrent = config.prefetch_concurrency.max(1) as usize;
    let provider_cfg = config.active_provider().clone();
    let resolved_model = config.resolve_model_config(None);
    let model = resolved_model.model;
    let temperature = resolved_model.temperature;
    let target_lang = config.translation_target_language.clone();
    let extra_params = resolved_model.extra_params.clone();

    tracing::info!(
        job = %job.id,
        kind = %job.job_kind,
        target_count = target_ids.len(),
        source_lang = %source_lang,
        target_lang = %target_lang,
        model = %model,
        max_concurrent,
        "job execution started",
    );

    match job.job_kind.as_str() {
        "prefetch_chapters" => {
            execute_prefetch_chapters(
                db,
                cache,
                llm_limiter,
                &job,
                &target_ids,
                &source_lang,
                &target_lang,
                &model,
                temperature,
                &extra_params,
                &provider_cfg,
                max_concurrent,
                event_bus,
            )
            .await?;
        }
        "retranslate_sections" => {
            execute_retranslate_sections(
                db,
                cache,
                llm_limiter,
                &job,
                &target_ids,
                &source_lang,
                &target_lang,
                &model,
                temperature,
                &extra_params,
                &provider_cfg,
                max_concurrent,
                event_bus,
            )
            .await?;
        }
        other => {
            tracing::error!(job = %job.id, kind = %other, "unknown job_kind");
            finish_job(
                db,
                &job.id,
                "failed",
                0,
                Some(&format!("unknown job_kind: {}", other)),
                Some("unknown_job_kind"),
            )
            .await?;
        }
    }

    Ok(())
}

async fn execute_prefetch_chapters(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    llm_limiter: &SharedLlmRateLimiter,
    job: &entities::translation_jobs::Model,
    chapter_ids: &[String],
    source_lang: &str,
    target_lang: &str,
    model: &str,
    temperature: f32,
    extra_params: &serde_json::Value,
    provider_cfg: &crate::config::LlmProviderConfig,
    max_concurrent: usize,
    event_bus: &EventBus,
) -> Result<(), sea_orm::DbErr> {
    let _max_concurrent = max_concurrent; // kept for API compatibility; agent handles its own flow
    let total = chapter_ids.len() as i64;
    let mut attempt_done: i64 = 0;
    let mut failed_ids: Vec<String> = Vec::new();
    let mut last_error: Option<String> = None;

    let direction = format!("{} -> {}", source_lang, target_lang);
    let provider_name = {
        let p = build_provider(provider_cfg);
        p.name().to_string()
    };

    for chapter_id in chapter_ids {
        // Load chapter
        let chapter = match entities::chapters::Entity::find_by_id(chapter_id)
            .one(db)
            .await?
        {
            Some(ch) => ch,
            None => {
                tracing::warn!(job = %job.id, "chapter {} not found, skipping", chapter_id);
                failed_ids.push(chapter_id.clone());
                attempt_done += 1;
                update_progress(db, &job.id, attempt_done).await?;
                event_bus.publish(TranslationEvent {
                    novel_id: job.novel_id.clone(),
                    kind: TranslationEventKind::JobProgress {
                        job_id: job.id.clone(),
                        done: attempt_done,
                        total,
                    },
                });
                continue;
            }
        };

        // Load sections
        let sections = entities::chapter_sections::Entity::find()
            .filter(entities::chapter_sections::Column::ChapterId.eq(chapter_id))
            .filter(entities::chapter_sections::Column::Status.eq("active"))
            .order_by_asc(entities::chapter_sections::Column::SectionIdx)
            .all(db)
            .await?;

        // Build inputs map: check cache for each section, skip cached ones
        let mut inputs: HashMap<String, String> = HashMap::new();
        for sec in &sections {
            let source_hash = compute_source_hash(&sec.source_text);
            let cache_key = CacheKey {
                section_id: sec.id.clone(),
                source_text_hash: source_hash,
                prompt_version: PROMPT_VERSION,
                direction: direction.clone(),
            };
            if let Some(_cached) = cache.get(&cache_key).await {
                // Already cached — publish completion event
                event_bus.publish(TranslationEvent {
                    novel_id: job.novel_id.clone(),
                    kind: TranslationEventKind::SectionCompleted {
                        section_id: sec.id.clone(),
                        chapter_id: chapter_id.clone(),
                    },
                });
            } else {
                inputs.insert(sec.id.clone(), sec.source_text.clone());
            }
        }

        // Add title to inputs if present and not yet translated
        if let Some(ref title) = chapter.title {
            if chapter.translated_title.is_none() {
                inputs.insert(chapter_id.clone(), title.clone());
            }
        }

        let mut chapter_failed = false;

        if !inputs.is_empty() {
            // Acquire rate limiter permit
            let _permit = llm_limiter.acquire().await;

            // Create agent
            let translator_config = TranslatorConfig {
                db: db.clone(),
                user_id: job.user_id.clone(),
                novel_id: job.novel_id.clone(),
                provider: build_provider(provider_cfg),
                model: model.to_string(),
                temperature,
                extra_params: extra_params.clone(),
            };
            let translator = create_default_translator(translator_config);

            // Call agent.translate
            match translator.translate(inputs, source_lang, target_lang).await {
                Ok(results) => {
                    // Compute glossary version once per chapter
                    let glossary_version =
                        compute_glossary_version(db, &job.user_id, &job.novel_id).await;

                    // Write cache for section results
                    for sec in &sections {
                        if let Some(translated) = results.get(&sec.id) {
                            let source_hash = compute_source_hash(&sec.source_text);
                            let cache_key = CacheKey {
                                section_id: sec.id.clone(),
                                source_text_hash: source_hash,
                                prompt_version: PROMPT_VERSION,
                                direction: direction.clone(),
                            };
                            if let Err(e) = cache
                                .put(
                                    &cache_key,
                                    &job.user_id,
                                    &job.novel_id,
                                    &provider_name,
                                    model,
                                    glossary_version,
                                    translated.clone(),
                                )
                                .await
                            {
                                tracing::warn!(
                                    "worker cache write error for section {}: {:?}",
                                    sec.id,
                                    e
                                );
                            }
                            event_bus.publish(TranslationEvent {
                                novel_id: job.novel_id.clone(),
                                kind: TranslationEventKind::SectionCompleted {
                                    section_id: sec.id.clone(),
                                    chapter_id: chapter_id.clone(),
                                },
                            });
                        }
                    }

                    // Write translated title
                    if let Some(translated_title) = results.get(chapter_id) {
                        entities::chapters::Entity::update_many()
                            .col_expr(
                                entities::chapters::Column::TranslatedTitle,
                                Expr::value(translated_title.clone()),
                            )
                            .filter(entities::chapters::Column::Id.eq(chapter_id))
                            .exec(db)
                            .await?;
                        event_bus.publish(TranslationEvent {
                            novel_id: job.novel_id.clone(),
                            kind: TranslationEventKind::TitleCompleted {
                                chapter_id: chapter_id.clone(),
                            },
                        });
                    }
                }
                Err(e) => {
                    chapter_failed = true;
                    last_error = Some(format!("{:?}", e));
                    tracing::warn!(
                        "worker agent translate error for chapter {}: {:?}",
                        chapter_id,
                        e
                    );
                }
            }
        }

        if chapter_failed {
            failed_ids.push(chapter_id.clone());
        }

        attempt_done += 1;
        update_progress(db, &job.id, attempt_done).await?;
        event_bus.publish(TranslationEvent {
            novel_id: job.novel_id.clone(),
            kind: TranslationEventKind::JobProgress {
                job_id: job.id.clone(),
                done: attempt_done,
                total,
            },
        });

        tracing::debug!(
            job = %job.id,
            attempt_done,
            total,
            progress = format!("{:.0}%", attempt_done as f64 / total as f64 * 100.0),
            "chapter done",
        );
    }

    finalize_job(db, job, attempt_done, total, &failed_ids, last_error, event_bus).await
}

async fn execute_retranslate_sections(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    llm_limiter: &SharedLlmRateLimiter,
    job: &entities::translation_jobs::Model,
    section_ids: &[String],
    source_lang: &str,
    target_lang: &str,
    model: &str,
    temperature: f32,
    extra_params: &serde_json::Value,
    provider_cfg: &crate::config::LlmProviderConfig,
    _max_concurrent: usize,
    event_bus: &EventBus,
) -> Result<(), sea_orm::DbErr> {
    let direction = format!("{} -> {}", source_lang, target_lang);
    let provider_name = {
        let p = build_provider(provider_cfg);
        p.name().to_string()
    };
    let total = section_ids.len() as i64;

    // 1. Load sections from DB by section_ids
    let sections = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::NovelId.eq(&job.novel_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .filter(entities::chapter_sections::Column::Id.is_in(section_ids.iter().cloned()))
        .order_by_asc(entities::chapter_sections::Column::SectionIdx)
        .all(db)
        .await?;

    // 2. Check for missing/inactive sections -> add to failed_ids
    let requested: HashSet<String> = section_ids.iter().cloned().collect();
    let found: HashSet<String> = sections.iter().map(|s| s.id.clone()).collect();
    let chapter_ids: HashSet<String> = sections.iter().map(|s| s.chapter_id.clone()).collect();

    let mut failed_ids: Vec<String> = section_ids
        .iter()
        .filter(|id| !found.contains(*id))
        .cloned()
        .collect();
    let mut last_error: Option<String> = None;

    if !failed_ids.is_empty() {
        tracing::warn!(
            job = %job.id,
            missing_count = failed_ids.len(),
            requested_count = requested.len(),
            found_count = found.len(),
            "retranslate targets missing or inactive"
        );
        last_error = Some(format!(
            "missing_or_inactive_sections: {}",
            failed_ids.join(",")
        ));
    }

    // 3. Build inputs map (NO cache check for retranslate — always force fresh translation)
    let mut inputs: HashMap<String, String> = HashMap::new();
    for sec in &sections {
        inputs.insert(sec.id.clone(), sec.source_text.clone());
    }

    // Add titles for all chapters that contain these sections
    for ch_id in &chapter_ids {
        if let Some(chapter) = entities::chapters::Entity::find_by_id(ch_id).one(db).await? {
            if let Some(ref title) = chapter.title {
                inputs.insert(ch_id.clone(), title.clone());
            }
        }
    }

    // 4. Translate via agent
    let mut attempt_done: i64 = 0;
    let section_chapter_map: HashMap<String, String> =
        sections.iter().map(|s| (s.id.clone(), s.chapter_id.clone())).collect();

    if !inputs.is_empty() {
        let _permit = llm_limiter.acquire().await;

        let translator_config = TranslatorConfig {
            db: db.clone(),
            user_id: job.user_id.clone(),
            novel_id: job.novel_id.clone(),
            provider: build_provider(provider_cfg),
            model: model.to_string(),
            temperature,
            extra_params: extra_params.clone(),
        };
        let translator = create_default_translator(translator_config);

        match translator.translate(inputs, source_lang, target_lang).await {
            Ok(results) => {
                // 5a. Compute glossary version once
                let glossary_version =
                    compute_glossary_version(db, &job.user_id, &job.novel_id).await;

                // 5b. Write cache for each section result & publish events
                for sec in &sections {
                    if let Some(translated) = results.get(&sec.id) {
                        let source_hash = compute_source_hash(&sec.source_text);
                        let cache_key = CacheKey {
                            section_id: sec.id.clone(),
                            source_text_hash: source_hash,
                            prompt_version: PROMPT_VERSION,
                            direction: direction.clone(),
                        };
                        if let Err(e) = cache
                            .put(
                                &cache_key,
                                &job.user_id,
                                &job.novel_id,
                                &provider_name,
                                model,
                                glossary_version,
                                translated.clone(),
                            )
                            .await
                        {
                            tracing::warn!(
                                "worker cache write error for section {}: {:?}",
                                sec.id,
                                e
                            );
                        }

                        event_bus.publish(TranslationEvent {
                            novel_id: job.novel_id.clone(),
                            kind: TranslationEventKind::SectionCompleted {
                                section_id: sec.id.clone(),
                                chapter_id: section_chapter_map.get(&sec.id).cloned().unwrap_or_default(),
                            },
                        });
                    }
                    // 5e. Progress per section (only for sections, not titles)
                    attempt_done += 1;
                    update_progress(db, &job.id, attempt_done).await?;
                    event_bus.publish(TranslationEvent {
                        novel_id: job.novel_id.clone(),
                        kind: TranslationEventKind::JobProgress {
                            job_id: job.id.clone(),
                            done: attempt_done,
                            total,
                        },
                    });
                }

                // 5c. Update translated_title for each chapter
                for ch_id in &chapter_ids {
                    if let Some(translated_title) = results.get(ch_id) {
                        entities::chapters::Entity::update_many()
                            .col_expr(
                                entities::chapters::Column::TranslatedTitle,
                                Expr::value(translated_title.clone()),
                            )
                            .filter(entities::chapters::Column::Id.eq(ch_id))
                            .exec(db)
                            .await?;
                        event_bus.publish(TranslationEvent {
                            novel_id: job.novel_id.clone(),
                            kind: TranslationEventKind::TitleCompleted {
                                chapter_id: ch_id.clone(),
                            },
                        });
                    }
                }
            }
            Err(e) => {
                // 7. On failure: mark all section_ids as failed
                failed_ids = section_ids.to_vec();
                last_error = Some(format!("{:?}", e));
                tracing::warn!(
                    job = %job.id,
                    "retranslate agent error: {:?}",
                    e
                );
            }
        }
    }

    // 8. Finalize job
    finalize_job(db, job, attempt_done, total, &failed_ids, last_error, event_bus).await
}

async fn update_progress(
    db: &DatabaseConnection,
    job_id: &str,
    attempt_done: i64,
) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::AttemptDone,
            Expr::value(attempt_done),
        )
        .col_expr(
            entities::translation_jobs::Column::UpdatedAt,
            Expr::value(now),
        )
        .filter(entities::translation_jobs::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}

async fn finish_job(
    db: &DatabaseConnection,
    job_id: &str,
    status: &str,
    attempt_done: i64,
    error: Option<&str>,
    error_code: Option<&str>,
) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Status,
            Expr::value(status),
        )
        .col_expr(
            entities::translation_jobs::Column::AttemptDone,
            Expr::value(attempt_done),
        )
        .col_expr(
            entities::translation_jobs::Column::LastErrorMessage,
            Expr::value(error.map(|s| s.to_string())),
        )
        .col_expr(
            entities::translation_jobs::Column::LastErrorCode,
            Expr::value(error_code.map(|s| s.to_string())),
        )
        .col_expr(
            entities::translation_jobs::Column::UpdatedAt,
            Expr::value(now),
        )
        .filter(entities::translation_jobs::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}

/// Retry convergence: if failed_ids is non-empty and retries remain,
/// atomically replace workset_json with the failed subset.
async fn finalize_job(
    db: &DatabaseConnection,
    job: &entities::translation_jobs::Model,
    attempt_done: i64,
    total: i64,
    failed_ids: &[String],
    last_error: Option<String>,
    event_bus: &EventBus,
) -> Result<(), sea_orm::DbErr> {
    if failed_ids.is_empty() {
        finish_job(db, &job.id, "done", total, None, None).await?;
        event_bus.publish(TranslationEvent {
            novel_id: job.novel_id.clone(),
            kind: TranslationEventKind::JobCompleted {
                job_id: job.id.clone(),
                status: "done".to_string(),
            },
        });
        check_and_mark_all_prefetched(db, &job.novel_id).await?;
        tracing::info!(
            job = %job.id,
            kind = %job.job_kind,
            status = "done",
            attempt_done = total,
            total,
            "job finished",
        );
        return Ok(());
    }

    if job.retry_count < job.max_retries {
        let new_retry_count = job.retry_count + 1;
        let new_workset = serde_json::to_string(&failed_ids).unwrap();
        let new_attempt_total = failed_ids.len() as i64;
        let now = chrono::Utc::now().timestamp();

        entities::translation_jobs::Entity::update_many()
            .col_expr(
                entities::translation_jobs::Column::Status,
                Expr::value("retrying"),
            )
            .col_expr(
                entities::translation_jobs::Column::WorksetJson,
                Expr::value(new_workset),
            )
            .col_expr(
                entities::translation_jobs::Column::AttemptTotal,
                Expr::value(new_attempt_total),
            )
            .col_expr(
                entities::translation_jobs::Column::AttemptDone,
                Expr::value(0_i64),
            )
            .col_expr(
                entities::translation_jobs::Column::RetryCount,
                Expr::value(new_retry_count),
            )
            .col_expr(
                entities::translation_jobs::Column::LastErrorMessage,
                Expr::value(last_error.clone()),
            )
            .col_expr(
                entities::translation_jobs::Column::LastErrorCode,
                Expr::value("provider_request_failed"),
            )
            .col_expr(
                entities::translation_jobs::Column::UpdatedAt,
                Expr::value(now),
            )
            .filter(entities::translation_jobs::Column::Id.eq(&job.id))
            .exec(db)
            .await?;

        tracing::info!(
            job = %job.id,
            kind = %job.job_kind,
            status = "retrying",
            failed_count = failed_ids.len(),
            new_workset_size = new_attempt_total,
            retry_count = new_retry_count,
            "job retrying with converged workset",
        );
    } else {
        finish_job(
            db,
            &job.id,
            "failed",
            attempt_done,
            last_error.as_deref(),
            Some("retry_exhausted"),
        )
        .await?;
        event_bus.publish(TranslationEvent {
            novel_id: job.novel_id.clone(),
            kind: TranslationEventKind::JobCompleted {
                job_id: job.id.clone(),
                status: "failed".to_string(),
            },
        });
        tracing::info!(
            job = %job.id,
            kind = %job.job_kind,
            status = "failed",
            attempt_done,
            total,
            failed_count = failed_ids.len(),
            retry_count = job.retry_count,
            "job exhausted retries",
        );
    }

    Ok(())
}

async fn recover_running_jobs(db: &DatabaseConnection) {
    let now = chrono::Utc::now().timestamp();
    let result = entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Status,
            Expr::value("queued"),
        )
        .col_expr(
            entities::translation_jobs::Column::AttemptDone,
            Expr::value(0_i64),
        )
        .col_expr(
            entities::translation_jobs::Column::UpdatedAt,
            Expr::value(now),
        )
        .filter(entities::translation_jobs::Column::Status.eq("running"))
        .exec(db)
        .await;

    match result {
        Ok(result) => {
            if result.rows_affected > 0 {
                tracing::info!(
                    "recovered {} running jobs back to queued",
                    result.rows_affected
                );
            }
        }
        Err(e) => tracing::error!("failed to recover jobs: {:?}", e),
    }
}

/// Job 完成后检查小说是否所有章节都已预取，若是则标记 all_prefetched = true
async fn check_and_mark_all_prefetched(
    db: &DatabaseConnection,
    novel_id: &str,
) -> Result<(), sea_orm::DbErr> {
    let remaining = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(novel_id))
        .filter(entities::chapters::Column::IsPrefetch.eq(false))
        .count(db)
        .await?;

    if remaining == 0 {
        entities::novels::Entity::update_many()
            .col_expr(
                entities::novels::Column::AllPrefetched,
                Expr::value(true),
            )
            .filter(entities::novels::Column::Id.eq(novel_id))
            .exec(db)
            .await?;
        tracing::info!(novel = %novel_id, "all chapters prefetched");
    }

    Ok(())
}
