use laravel::Application;
use laravel::config::database::ConnectionConfig;
use laravel::foundation::ApplicationBuilder;

/// In-memory SQLite, or a disposable Postgres when `SAOLA_TEST_PG_URL` is set
/// (needs `--features database-postgres`; each test gets its own isolated database copy).
#[allow(dead_code)]
pub fn configure() -> ApplicationBuilder {
    let base = Application::configure().for_testing(env!("CARGO_MANIFEST_DIR"));
    match std::env::var("SAOLA_TEST_PG_URL") {
        Ok(url) => base.with_envs([("DATABASE_URL", url)]).refresh_database(),
        Err(_) => base.with_config(|config, _| {
            let mut c = ConnectionConfig::new("sqlite::memory:");
            c.max_connections = 1;
            config.database.default = "app".into();
            config.database.add_connection("app", c);
        }),
    }
}
