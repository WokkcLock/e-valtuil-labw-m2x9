use std::sync::Arc;

use elab_server::admin;
use elab_server::state::AppState;

#[allow(unused_imports)]
use elab_server::modules;
use tracing_subscriber::fmt::time::ChronoLocal;
use tracing_subscriber::prelude::*;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.len() > 1 && args[1] == "admin" {
        // Admin CLI doesn't need tokio runtime for tracing init
        let rt = tokio::runtime::Runtime::new().expect("failed to create tokio runtime");
        rt.block_on(run_admin_cli(&args));
        return;
    }

    // Load config file first (backend-config.toml)
    let cfg = elab_server::config::Config::load().expect("failed to load backend config");

    // Init tracing — must be before tokio::runtime to get local UTC offset
    // LOG_LEVEL values: trace, debug, info, warn, error
    // - trace: full request/response body (verbose)
    // - debug: request summary (url, model, direction, char counts, status)
    // - info:  startup/shutdown only
    // - warn:  retries only
    // - error: failures only
    // Environment LOG_LEVEL overrides file config log_level.
    //
    // 两个 layer 共用同一 timer：
    //   - file（JSON，按天 rolling，路径 cfg.log_file + .YYYY-MM-DD）—— jq 可查
    //   - console（pretty，stderr）—— 人类可读
    // 注意：log_guard 必须存活到进程结束，否则 non-blocking writer 丢尾部日志。
    //       此处 bind 到 main 体内，随 main 退出自然 drop flush。
    let log_level = std::env::var("LOG_LEVEL").unwrap_or_else(|_| cfg.log_level.clone());
    let env_filter =
        tracing_subscriber::EnvFilter::new(format!("elab_server={log_level},tower_http=warn"));

    let file_appender = tracing_appender::rolling::daily(".", &cfg.log_file);
    let (file_writer, log_guard) = tracing_appender::non_blocking(file_appender);
    let timer = ChronoLocal::new("%Y-%m-%d %H:%M:%S%.3f".to_string());

    tracing_subscriber::registry()
        .with(env_filter)
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_timer(timer.clone())
                .with_writer(file_writer),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .with_timer(timer)
                .with_writer(std::io::stderr),
        )
        .init();
    tracing::info!(
        log_level = %log_level,
        log_file = %cfg.log_file,
        "logging initialized"
    );
    tracing::info!("config loaded");
    tracing::info!("  host={}, port={}", cfg.app_host, cfg.app_port);
    tracing::info!(
        "  base_url={}, cors_any={}",
        cfg.app_base_url,
        cfg.app_cors_allow_any
    );
    tracing::info!("  db={}", cfg.database_url);
    tracing::info!(
        "  upload_dir={}, cover_dir={}",
        cfg.upload_dir,
        cfg.cover_dir
    );
    tracing::info!(
        "  llm_provider={}, model={}",
        cfg.llm_active_provider,
        cfg.active_provider().default_model
    );
    tracing::info!(
        "  cache_l1_enabled={}, section_split_target_scalar_count={}",
        cfg.cache_l1_enabled,
        cfg.section_split_target_scalar_count,
    );

    tracing::debug!("debug log");
    tracing::trace!("trace log");

    // Ensure data directories exist
    std::fs::create_dir_all(&cfg.upload_dir).expect("failed to create upload dir");
    std::fs::create_dir_all(&cfg.cover_dir).expect("failed to create cover dir");

    // Init tokio runtime after tracing (local_rfc_3339 needs single-threaded context)
    let rt = tokio::runtime::Runtime::new().expect("failed to create tokio runtime");

    // log_guard 显式绑定到 main 体内（随 main 退出 drop，触发 non-blocking writer flush）。
    // 上面 tracing init 中 `log_guard` 是局部变量，若不显式持有，作用域结束后会立即 drop，
    // 导致尾部日志丢失。用 `let _log_guard = ...` 提升到 main 作用域。
    let _log_guard = log_guard;

    rt.block_on(async move {
        // Init database
        let db = elab_server::db::init_db(&cfg.database_url)
            .await
            .expect("failed to initialize database");

        let server_addr = format!("{}:{}", cfg.app_host, cfg.app_port);

        // ── 启动恢复：扫卡在 running/bootstrap/translating 的 premium job → reset queued ──
        // 服务崩溃/重启后，未完成的 job 会滞留为"运行中"状态，worker 不会重新拾取。
        // 这里把它们重置为 queued，再入队让新 spawn 的 worker 消费。
        let recovered =
            elab_server::modules::translation::worker::recover_incomplete_jobs(&db)
                .await
                .unwrap_or_default();
        tracing::info!(
            recovered_count = recovered.len(),
            "recovered incomplete premium jobs"
        );

        // ── 构造真实 premium pipeline + cancel_registry + worker 池 ──
        // Pipeline 依赖：db + Arc<Config> + Arc<LlmClient>。
        // LlmClient 用 active_provider 的 default model 构造（与 example 一致）。
        let cfg_arc = Arc::new(cfg);
        let llm_client = elab_server::modules::translation::llm_client::LlmClient
            ::with_provider_default_model(cfg_arc.active_provider());
        let pipeline = Arc::new(
            elab_server::modules::translation::premium::PremiumPipeline::new(
                db.clone(),
                Arc::clone(&cfg_arc),
                Arc::new(llm_client),
            ),
        );
        let cancel_registry: elab_server::modules::translation::worker::CancelRegistry =
            Arc::new(tokio::sync::RwLock::new(Default::default()));

        // Spawn 真实 worker 池：每个 worker 从共享 receiver 拉 job_id，
        // 调用 run_job（内部 atomic claim → resume → 更新 status，含 catch_unwind 兜 panic）。
        let worker_count = cfg_arc.premium_worker_count;
        let db2 = db.clone();
        let cancel2 = Arc::clone(&cancel_registry);
        let pipe2 = Arc::clone(&pipeline);
        let job_queue = Arc::new(
            elab_server::modules::translation::worker::JobQueue::spawn(
                worker_count,
                move |job_id: String| {
                    let db = db2.clone();
                    let pipe = Arc::clone(&pipe2);
                    let cancel = Arc::clone(&cancel2);
                    async move {
                        elab_server::modules::translation::worker::run_job(
                            db, pipe, job_id, cancel,
                        )
                        .await;
                    }
                },
            ),
        );
        tracing::info!(worker_count, "premium worker pool spawned");

        // 重入恢复的 job（recover 已把它们 reset 为 queued，这里只是入队让 worker 消费）
        for id in &recovered {
            job_queue.enqueue(id.clone()).await;
        }

        let state = AppState::new(db, cfg_arc, job_queue, cancel_registry);

        // Build router
        let router = elab_server::app::build_router(state.clone());

        // Graceful shutdown on Ctrl+C
        {
            let ctrl_cancel = state.cancel_token.clone();
            tokio::spawn(async move {
                tokio::signal::ctrl_c().await.ok();
                tracing::info!("received shutdown signal");
                ctrl_cancel.cancel();
            });
        }

        // Start server
        let listener = tokio::net::TcpListener::bind(&server_addr).await.unwrap();
        tracing::info!("server listening on {}", server_addr);

        let shutdown_token = state.cancel_token.clone();
        axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                shutdown_token.cancelled().await;
            })
            .await
            .unwrap();
    });
}

async fn run_admin_cli(args: &[String]) {
    if args.len() < 3 {
        eprintln!("Usage: elab-server admin <command> [args...]");
        eprintln!("Commands:");
        eprintln!("  user create --email <email> --password <password>");
        std::process::exit(1);
    }

    match args[2].as_str() {
        "user" => {
            if args.len() < 4 || args[3] != "create" {
                eprintln!(
                    "Usage: elab-server admin user create --email <email> --password <password>"
                );
                std::process::exit(1);
            }

            let mut email = String::new();
            let mut password = String::new();

            let mut i = 4;
            while i < args.len() {
                match args[i].as_str() {
                    "--email" if i + 1 < args.len() => {
                        email = args[i + 1].clone();
                        i += 2;
                    }
                    "--password" if i + 1 < args.len() => {
                        password = args[i + 1].clone();
                        i += 2;
                    }
                    _ => {
                        eprintln!("Unknown argument: {}", args[i]);
                        std::process::exit(1);
                    }
                }
            }

            if email.is_empty() || password.is_empty() {
                eprintln!("Error: --email and --password are required");
                std::process::exit(1);
            }

            let cfg = elab_server::config::Config::load().expect("failed to load backend config");
            let db = elab_server::db::init_db(&cfg.database_url)
                .await
                .expect("failed to initialize database");

            if let Err(e) = admin::admin_create_user(&db, &email, &password).await {
                eprintln!("Error: {}", e);
                std::process::exit(1);
            }
        }
        _ => {
            eprintln!("Unknown admin command: {}", args[2]);
            std::process::exit(1);
        }
    }
}
