mod config;
mod db;
mod error;

fn main() {
    dotenvy::dotenv().ok();
    let cfg = config::Config::from_env();
    println!("Config loaded: {:?}:{}", cfg.app_host, cfg.app_port);
}
