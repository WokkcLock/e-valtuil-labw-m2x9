mod config;

fn main() {
    dotenvy::dotenv().ok();
    let cfg = config::Config::from_env();
    println!("Config loaded: {:?}:{}", cfg.app_host, cfg.app_port);
}
