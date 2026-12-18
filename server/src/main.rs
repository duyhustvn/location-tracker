mod auth;
mod config;
mod geocoder;
mod kafka;
mod models;
mod routes;
mod storage;

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum_server::Handle;
use axum_server::tls_rustls::RustlsConfig;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::config::{AppConfig, RunMode};
use crate::geocoder::LazyGeocodeService;
use crate::kafka::consumer::KafkaBatchWorker;
use crate::kafka::producer::KafkaLocationProducer;
use crate::routes::{AppState, build_router};
use crate::storage::LocationRepository;
use crate::storage::clickhouse::ClickHouseStore;
use crate::storage::postgres::PostgresStore;
use crate::storage::redis::RedisStore;

#[tokio::main]
async fn main() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let _ = dotenvy::dotenv();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "location_server=info,tower_http=info".into()),
        )
        .init();

    let config = Arc::new(AppConfig::from_env());
    info!(
        mode = ?config.run_mode,
        bind = %config.bind_addr,
        auth_enabled = config.auth_enabled,
        geocoder = ?config.geocoder_provider,
        "Starting Location Tracker Rust Server (HTTPS-Only)"
    );

    // Connect storage backends
    let clickhouse = ClickHouseStore::new(&config)?;
    clickhouse
        .ensure_schema()
        .await
        .context("ClickHouse schema initialization failed")?;

    let postgres = PostgresStore::connect(&config.database_url).await?;
    postgres
        .ensure_schema()
        .await
        .context("PostgreSQL/PostGIS schema initialization failed")?;

    let redis = RedisStore::connect(&config.redis_url).await?;
    redis.ping().await.context("Redis ping failed")?;

    let location_repo: Arc<dyn LocationRepository> = Arc::new(clickhouse);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Spawn Kafka Batch Flusher Worker when mode is All or Worker
    let worker_handle = if matches!(config.run_mode, RunMode::All | RunMode::Worker) {
        let worker = KafkaBatchWorker::new(
            &config,
            location_repo.clone(),
            postgres.clone(),
            redis.clone(),
        )?;
        let rx = shutdown_rx.clone();
        Some(tokio::spawn(async move {
            worker.run(rx).await;
        }))
    } else {
        None
    };

    // Spawn graceful shutdown signal listener
    let server_handle = Handle::new();
    {
        let shutdown_tx = shutdown_tx.clone();
        let server_handle = server_handle.clone();
        tokio::spawn(async move {
            shutdown_signal().await;
            warn!("Shutdown signal received, stopping server & worker gracefully...");
            let _ = shutdown_tx.send(true);
            server_handle.graceful_shutdown(Some(std::time::Duration::from_secs(10)));
        });
    }

    // Start HTTPS-only Axum Server when mode is All or Ingest
    if matches!(config.run_mode, RunMode::All | RunMode::Ingest) {
        let producer = KafkaLocationProducer::new(&config)?;
        let geocoder = LazyGeocodeService::new(&config, postgres.clone(), redis.clone())?;

        let state = AppState {
            config: config.clone(),
            producer,
            location_repo,
            postgres,
            redis,
            geocoder,
        };

        let app = build_router(state);
        let addr: SocketAddr = config
            .bind_addr
            .parse()
            .with_context(|| format!("Invalid BIND_ADDR: {}", config.bind_addr))?;

        let tls_config = RustlsConfig::from_pem_file(&config.tls_cert_path, &config.tls_key_path)
            .await
            .with_context(|| {
                format!(
                    "Failed to load TLS cert/key ({} / {}). Run ./scripts/gen_certs.sh first!",
                    config.tls_cert_path, config.tls_key_path
                )
            })?;

        info!("Listening on https://{addr} (HTTP cleartext disabled)");
        axum_server::bind_rustls(addr, tls_config)
            .handle(server_handle)
            .serve(app.into_make_service())
            .await?;
    }

    if let Some(handle) = worker_handle {
        let _ = handle.await;
    }

    info!("Server exited cleanly");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
