pub mod admin_api;
pub mod ingest;

use std::sync::Arc;

use axum::Router;
use axum::routing::{get, post};
use tower_http::compression::CompressionLayer;
use tower_http::decompression::RequestDecompressionLayer;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;

use crate::config::AppConfig;
use crate::geocoder::LazyGeocodeService;
use crate::kafka::producer::KafkaLocationProducer;
use crate::storage::{LocationRepository, postgres::PostgresStore, redis::RedisStore};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub producer: KafkaLocationProducer,
    pub location_repo: Arc<dyn LocationRepository>,
    pub postgres: PostgresStore,
    pub redis: RedisStore,
    pub geocoder: LazyGeocodeService,
}

pub fn build_router(state: AppState) -> Router {
    let api = Router::new()
        .route("/health", get(ingest::health))
        .route("/locations", post(ingest::ingest_single).get(admin_api::get_locations))
        .route("/locations/batch", post(ingest::ingest_batch))
        .route("/admin/config", get(admin_api::get_admin_config))
        .route("/admin/login", post(admin_api::login))
        .route("/admin/logout", post(admin_api::logout))
        .route("/devices", get(admin_api::list_devices))
        .route("/geocode/resolve", post(admin_api::resolve_geocode));

    let local_static = std::path::PathBuf::from("static");
    let static_dir = if local_static.is_dir() {
        local_static
    } else {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("static")
    };

    Router::new()
        .nest("/api/v1", api)
        .fallback_service(ServeDir::new(static_dir).append_index_html_on_directories(true))
        .layer(RequestBodyLimitLayer::new(2 * 1024 * 1024)) // 2 MB max payload
        .layer(RequestDecompressionLayer::new())
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
