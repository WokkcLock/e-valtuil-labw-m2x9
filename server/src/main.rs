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
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "elab_server=debug,tower_http=debug".into()),
        )
        .init();

    // Load config
    let cfg = elab_server::config::Config::from_env();
    tracing::info!("config loaded");

    // Ensure data directories exist
    std::fs::create_dir_all(&cfg.upload_dir).expect("failed to create upload dir");
    std::fs::create_dir_all(&cfg.cover_dir).expect("failed to create cover dir");

    // Init database
    let pool = elab_server::db::init_pool(&cfg.database_url)
        .await
        .expect("failed to initialize database");

    let state = AppState::new(pool, cfg.clone());

    // Spawn translation worker
    {
        let worker_pool = state.pool.clone();
        let worker_cache = (*state.translation_cache).clone();
        let worker_config = (*state.config).clone();
        let worker_cancel = state.cancel_token.clone();
        tokio::spawn(async move {
            crate::modules::translation::jobs::run_worker(worker_pool, worker_cache, worker_config, worker_cancel).await;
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
            let pool = elab_server::db::init_pool(&cfg.database_url)
                .await
                .expect("failed to initialize database");

            if let Err(e) = admin::admin_create_user(&pool, &email, &password).await {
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
