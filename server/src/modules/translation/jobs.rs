use std::collections::VecDeque;

use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use sea_orm::sea_query::Expr;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::entities;
use crate::modules::translation::cache::TranslationCache;
use crate::modules::translation::providers::build_provider;
use crate::modules::translation::rate_limiter::SharedLlmRateLimiter;
use crate::modules::translation::service::TranslationService;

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
            .col_expr(entities::translation_jobs::Column::Status, Expr::value("running"))
            .col_expr(entities::translation_jobs::Column::UpdatedAt, Expr::value(now))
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

        tracing::debug!(claimed = claimed_count, buffered = jobs.len(), "job queue refilled");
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
) {
    tracing::info!("translation worker started");

    let queue = JobQueue::new(JOB_BATCH_SIZE);

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                tracing::info!("translation worker shutting down, recovering running jobs");
                recover_running_jobs(&db).await;
                break;
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                if let Err(e) = poll_and_execute(&db, &cache, &config, &llm_limiter, &queue).await {
                    tracing::error!("worker poll error: {:?}", e);
                }
            }
        }
    }
}

async fn recover_running_jobs(db: &DatabaseConnection) {
    let now = chrono::Utc::now().timestamp();
    let result = entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Status,
            Expr::value("queued"),
        )
        .col_expr(
            entities::translation_jobs::Column::Progress,
            Expr::value(0.0_f64),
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

async fn poll_and_execute(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    config: &Config,
    llm_limiter: &SharedLlmRateLimiter,
    queue: &JobQueue,
) -> Result<(), sea_orm::DbErr> {
    // 从队列中尝试获取下一个待处理的翻译任务
    let job = match queue.claim_next(db).await? {
        Some(j) => j,
        None => return Ok(()), // 没有待处理的任务，直接返回
    };

    tracing::info!("worker claimed job {} for novel {}", job.id, job.novel_id);

    // 查询小说信息，解析源语言（如果小说不存在或未设置源语言，则默认为自动检测）
    let source_lang = match entities::novels::Entity::find_by_id(&job.novel_id)
        .one(db)
        .await?
    {
        Some(novel) => novel.source_language.unwrap_or_else(|| "auto-detect".to_string()),
        None => "auto-detect".to_string(),
    };

    // 打印当前任务的详细参数信息
    tracing::info!(
        job = %job.id,
        novel = %job.novel_id,
        source_lang = %source_lang,
        target_lang = %config.translation_target_language,
        chapter_range = %format!("{}..{}", job.start_idx, if job.end_idx < 0 { "end".to_string() } else { job.end_idx.to_string() }),
        "job details",
    );

    // 构建章节查询：按小说ID筛选，并根据任务的起止索引范围进行过滤
    let mut query = entities::chapters_or_pages::Entity::find()
        .filter(entities::chapters_or_pages::Column::NovelId.eq(&job.novel_id));

    // 如果起始索引大于0，则只查询 >= start_idx 的章节
    if job.start_idx > 0 {
        query = query.filter(entities::chapters_or_pages::Column::Idx.gte(job.start_idx));
    }
    // 如果结束索引 >= 0，则只查询 <= end_idx 的章节（-1 表示到末尾）
    if job.end_idx >= 0 {
        query = query.filter(entities::chapters_or_pages::Column::Idx.lte(job.end_idx));
    }

    // 按索引升序获取所有目标章节
    let chapters = query
        .order_by_asc(entities::chapters_or_pages::Column::Idx)
        .all(db)
        .await?;

    // 计算总章节数，如果没有章节则直接标记任务完成
    let total = chapters.len() as f64;
    if total == 0.0 {
        finish_job(db, &job.id, "done", 1.0, None).await?;
        return Ok(());
    }

    // 从配置中解析并发数、模型、温度、目标语言等参数
    let max_concurrent = config.prefetch_concurrency.max(1) as usize; // 最大并发数，至少为1
    let provider_cfg = config.active_provider().clone(); // 当前激活的LLM提供商配置
    let resolved_model = config.resolve_model_config(None); // 解析模型配置（未指定时使用默认）
    let model = resolved_model.model; // 模型名称
    let temperature = resolved_model.temperature; // 生成温度
    let target_lang = config.translation_target_language.clone(); // 目标翻译语言
    let extra_params = resolved_model.extra_params.clone(); // 额外的模型参数

    tracing::info!(
        job = %job.id,
        max_concurrent,
        model = %model,
        "section concurrency limit",
    );

    // 已完成的章节数和最后一次错误信息
    let mut completed = 0usize;
    let mut last_error: Option<String> = None;

    // 遍历每个章节进行翻译
    for chapter in &chapters {
        tracing::debug!(
            job = %job.id,
            chapter_idx = chapter.idx,
            chapter_title = %chapter.title.as_deref().unwrap_or("(untitled)"),
            "processing chapter",
        );

        // 查询当前章节下所有状态为 "active" 的段落（sections），按索引升序排列
        let chapter_sections = entities::sections::Entity::find()
            .filter(entities::sections::Column::ChapterId.eq(&chapter.id))
            .filter(entities::sections::Column::Status.eq("active"))
            .order_by_asc(entities::sections::Column::Idx)
            .all(db)
            .await?;

        tracing::debug!(
            job = %job.id,
            chapter_idx = chapter.idx,
            section_count = chapter_sections.len(),
            "chapter sections loaded",
        );

        // 使用信号量控制段落翻译的并发数，避免同时发起过多请求
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(max_concurrent));
        let mut tasks = tokio::task::JoinSet::new();

        // 为每个段落创建异步翻译任务
        for sec in chapter_sections {
            // 获取信号量许可（如果已达并发上限则会等待）
            let permit = semaphore.clone().acquire_owned().await.unwrap();
            // 克隆必要的变量，因为异步任务需要 'static 生命周期
            let db_clone = db.clone();
            let cache_clone = cache.clone();
            let user_id = job.user_id.clone();
            let model = model.clone();
            let provider_cfg = provider_cfg.clone();
            let temperature = temperature;
            let source_lang = source_lang.clone();
            let target_lang = target_lang.clone();
            let extra_params = extra_params.clone();
            let limiter_clone = llm_limiter.clone();

            // 生成异步翻译任务
            tasks.spawn(async move {
                let _permit = permit; // 持有许可直到任务完成
                // 根据提供商配置构建翻译提供者实例
                let provider = build_provider(&provider_cfg);
                // 创建翻译服务实例并设置速率限制器
                let service = TranslationService::new(&db_clone, &cache_clone, provider.as_ref())
                    .with_limiter(&limiter_clone);
                // 执行段落翻译
                let result = service.translate_section(
                    &sec, &user_id, false, &model,
                    temperature, &source_lang, &target_lang, &extra_params,
                ).await;
                (sec.id, result) // 返回段落ID和翻译结果
            });
        }

        // 等待当前章节的所有翻译任务完成，并收集错误信息
        while let Some(res) = tasks.join_next().await {
            match res {
                Ok((sec_id, result)) => {
                    if let Err(e) = result {
                        // 记录翻译失败的最后一条错误（不会中断整个任务，继续翻译后续段落）
                        last_error = Some(format!("{:?}", e));
                        tracing::warn!("worker translate error for section {}: {:?}", sec_id, e);
                    }
                }
                Err(e) => {
                    // 任务Join错误（如 panic 或被取消）
                    last_error = Some(format!("task join error: {:?}", e));
                }
            }
        }

        // 一个章节的所有段落翻译完成，更新计数和进度
        completed += 1;
        let progress = completed as f64 / total;
        tracing::debug!(
            job = %job.id,
            chapter_idx = chapter.idx,
            progress = format!("{:.0}%", progress * 100.0),
            "chapter done",
        );
        // 将当前进度持久化到数据库
        update_progress(db, &job.id, progress).await?;
    }

    // 所有章节处理完毕，判断最终状态
    let (final_status, final_progress) = if completed == chapters.len() {
        ("done", 1.0)
    } else if job.retry_count < job.max_retries {
        ("retrying", completed as f64 / total)
    } else {
        ("failed", completed as f64 / total)
    };

    // 将任务标记为最终状态
    if final_status == "retrying" {
        let new_retry_count = job.retry_count + 1;
        finish_job_with_retry(db, &job.id, "retrying", final_progress, last_error, new_retry_count).await?;
    } else {
        finish_job(db, &job.id, final_status, final_progress, last_error).await?;
    }

    tracing::info!(
        job = %job.id,
        status = final_status,
        progress = format!("{:.0}%", final_progress * 100.0),
        retry_count = if final_status == "retrying" { job.retry_count + 1 } else { job.retry_count },
        "job finished",
    );
    Ok(())
}
async fn update_progress(
    db: &DatabaseConnection,
    job_id: &str,
    progress: f64,
) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Progress,
            Expr::value(progress),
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
    progress: f64,
    error: Option<String>,
) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Status,
            Expr::value(status),
        )
        .col_expr(
            entities::translation_jobs::Column::Progress,
            Expr::value(progress),
        )
        .col_expr(
            entities::translation_jobs::Column::ErrorMessage,
            Expr::value(error),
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

async fn finish_job_with_retry(
    db: &DatabaseConnection,
    job_id: &str,
    status: &str,
    progress: f64,
    error: Option<String>,
    retry_count: i64,
) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Status,
            Expr::value(status),
        )
        .col_expr(
            entities::translation_jobs::Column::Progress,
            Expr::value(progress),
        )
        .col_expr(
            entities::translation_jobs::Column::ErrorMessage,
            Expr::value(error),
        )
        .col_expr(
            entities::translation_jobs::Column::RetryCount,
            Expr::value(retry_count),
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
