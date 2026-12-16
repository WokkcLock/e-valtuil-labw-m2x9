mod admin;
mod app;

use std::sync::Arc;

use api::AppState;
use tracing_subscriber::fmt::time::ChronoLocal;
use tracing_subscriber::prelude::*;

fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.len() > 1 && args[1] == "admin" {
        let rt = tokio::runtime::Runtime::new().expect("failed to create tokio runtime");
        rt.block_on(run_admin_cli(&args));
        return;
    }

    let cfg = common::config::Config::load().expect("failed to load backend config");

    let log_level = std::env::var("LOG_LEVEL").unwrap_or_else(|_| cfg.log_level.clone());
    let env_filter = tracing_subscriber::EnvFilter::new(format!(
        "app={log_level},api={log_level},translate={log_level},common={log_level},tower_http=warn"
    ));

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
        "  cache_l1_enabled={}, section_split_target_scalar_count={}",
        cfg.cache_l1_enabled,
        cfg.section_split_target_scalar_count,
    );

    std::fs::create_dir_all(&cfg.upload_dir).expect("failed to create upload dir");
    std::fs::create_dir_all(&cfg.cover_dir).expect("failed to create cover dir");

    let rt = tokio::runtime::Runtime::new().expect("failed to create tokio runtime");
    let _log_guard = log_guard;

    rt.block_on(async move {
        let db = common::db::init_db(&cfg.database_url)
            .await
            .expect("failed to initialize database");

        let server_addr = format!("{}:{}", cfg.app_host, cfg.app_port);

        let recovered = translate::worker::recover_incomplete_jobs(&db)
            .await
            .unwrap_or_default();
        tracing::info!(
            recovered_count = recovered.len(),
            "recovered incomplete premium jobs"
        );

        let cfg_arc = Arc::new(cfg);
        // LLM 不再全局配置：每个任务开始时按用户的「流水线装载」组装各槽位的 client
        // 接口类型开关来自配置 [llm.api_types]，装载了被关闭类型的 provider 时任务直接报错
        let resolver = Arc::new(translate::provider_resolver::ProviderResolver::new(
            cfg_arc.llm_api_types,
        ));
        // 每个任务按自己登记的 pipeline_name 从注册表里选流水线；启动时确认默认流水线已注册，
        // 因为它是空名 / 已下线名称的兜底终点
        let registry = Arc::new(translate::pipeline::default_registry());
        let default = match registry.get(translate::pipeline::DEFAULT_PIPELINE_NAME) {
            Ok(pipeline) => pipeline,
            Err(err) => {
                tracing::error!(error = %err, "default pipeline is not registered");
                eprintln!("default pipeline is not registered: {err}");
                std::process::exit(2);
            }
        };
        tracing::info!(
            default_pipeline = default.name(),
            openai_chat = cfg_arc.llm_api_types.openai_chat,
            openai_responses = cfg_arc.llm_api_types.openai_responses,
            anthropic = cfg_arc.llm_api_types.anthropic,
            registered = ?registry.names(),
            "translation pipelines registered"
        );
        let cancel_registry: translate::worker::CancelRegistry =
            Arc::new(tokio::sync::RwLock::new(Default::default()));

        let worker_count = cfg_arc.premium_worker_count;
        let db2 = db.clone();
        let cfg2 = Arc::clone(&cfg_arc);
        let resolver2 = Arc::clone(&resolver);
        let cancel2 = Arc::clone(&cancel_registry);
        let registry2 = Arc::clone(&registry);
        let job_queue = Arc::new(translate::worker::JobQueue::spawn(
            worker_count,
            move |job_id: String| {
                let db = db2.clone();
                let cfg = Arc::clone(&cfg2);
                let resolver = Arc::clone(&resolver2);
                let registry = Arc::clone(&registry2);
                let cancel = Arc::clone(&cancel2);
                async move {
                    translate::worker::run_job(db, cfg, resolver, registry, job_id, cancel).await;
                }
            },
        ));
        tracing::info!(worker_count, "premium worker pool spawned");

        for id in &recovered {
            job_queue.enqueue(id.clone()).await;
        }

        let state = AppState::new(db, cfg_arc, resolver, job_queue, cancel_registry);
        let router = app::build_router(state.clone());

        {
            let ctrl_cancel = state.cancel_token.clone();
            tokio::spawn(async move {
                tokio::signal::ctrl_c().await.ok();
                tracing::info!("received shutdown signal");
                ctrl_cancel.cancel();
            });
        }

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
        eprintln!("Usage: app admin <command> [args...]");
        eprintln!("Commands:");
        eprintln!("  user create --email <email> --password <password> [--admin]");
        std::process::exit(1);
    }

    match args[2].as_str() {
        "user" => {
            if args.len() < 4 || args[3] != "create" {
                eprintln!(
                    "Usage: app admin user create --email <email> --password <password> [--admin]"
                );
                std::process::exit(1);
            }

            let mut email = String::new();
            let mut password = String::new();
            let mut is_admin = false;

            let mut i = 4;
            while i < args.len() {
                match args[i].as_str() {
                    "--admin" => {
                        is_admin = true;
                        i += 1;
                    }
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

            let cfg = common::config::Config::load().expect("failed to load backend config");
            let db = common::db::init_db(&cfg.database_url)
                .await
                .expect("failed to initialize database");

            if let Err(e) = admin::admin_create_user(&db, &email, &password, is_admin).await {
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
