use elab_server::admin;
use elab_server::state::AppState;

#[allow(unused_imports)]
use elab_server::modules;

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    let args: Vec<String> = std::env::args().collect();

    if args.len() > 1 && args[1] == "admin" {
        run_admin_cli(&args).await;
        return;
    }

    // Init tracing
    // LOG_LEVEL values: trace, debug, info, warn, error
    // - trace: full request/response body (verbose)
    // - debug: request summary (url, model, direction, char counts, status)
    // - info:  startup/shutdown only
    // - warn:  retries only
    // - error: failures only
    let log_level = std::env::var("LOG_LEVEL").ok();
    let env_filter = if let Some(level) = log_level.clone() {
        // Explicit LOG_LEVEL takes precedence over inherited RUST_LOG.
        tracing_subscriber::EnvFilter::new(format!("elab_server={level},tower_http=warn"))
    } else {
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "elab_server=info,tower_http=warn".into())
    };
    tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .init();
    tracing::info!(
        log_level = %log_level.unwrap_or_else(|| "(from RUST_LOG/default)".to_string()),
        "logging initialized"
    );

    // Load config
    let cfg = elab_server::config::Config::from_env();
    tracing::info!("config loaded");
    tracing::info!("  host={}, port={}", cfg.app_host, cfg.app_port);
    tracing::info!("  base_url={}, cors_any={}", cfg.app_base_url, cfg.app_cors_allow_any);
    tracing::info!("  db={}", cfg.database_url);
    tracing::info!("  upload_dir={}, cover_dir={}", cfg.upload_dir, cfg.cover_dir);
    tracing::info!("  openai_base_url={}, model={}", cfg.openai_base_url, cfg.openai_default_model);
    tracing::info!("  cache_l1_enabled={}, section_split_chars={}, prefetch_window={}",
        cfg.cache_l1_enabled, cfg.section_split_chars, cfg.prefetch_window_size);

    // Ensure data directories exist
    std::fs::create_dir_all(&cfg.upload_dir).expect("failed to create upload dir");
    std::fs::create_dir_all(&cfg.cover_dir).expect("failed to create cover dir");

    // Init database
    let db = elab_server::db::init_db(&cfg.database_url)
        .await
        .expect("failed to initialize database");

    let state = AppState::new(db, cfg.clone());

    // Spawn translation worker
    {
        let worker_db = state.db.clone();
        let worker_cache = (*state.translation_cache).clone();
        let worker_config = (*state.config).clone();
        let worker_limiter = state.llm_rate_limiter.clone();
        let worker_cancel = state.cancel_token.clone();
        tokio::spawn(async move {
            crate::modules::translation::jobs::run_worker(worker_db, worker_cache, worker_config, worker_limiter, worker_cancel).await;
        });
    }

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
    let addr = format!("{}:{}", cfg.app_host, cfg.app_port);
    let listener = tokio::net::TcpListener::bind(&addr).await.unwrap();
    tracing::info!("server listening on {}", addr);

    let shutdown_token = state.cancel_token.clone();
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            shutdown_token.cancelled().await;
        })
        .await
        .unwrap();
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
                eprintln!("Usage: elab-server admin user create --email <email> --password <password>");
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

            let cfg = elab_server::config::Config::from_env();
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
