pub mod admin_api;
pub mod ingest;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::http::header;
use axum::routing::{get, post};
use tower_http::compression::CompressionLayer;
use tower_http::decompression::RequestDecompressionLayer;
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;

use crate::config::AppConfig;
use crate::geocoder::LazyGeocodeService;
use crate::kafka::producer::KafkaLocationProducer;
use crate::storage::{LocationRepository, MetadataRepository, redis::RedisStore};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<AppConfig>,
    pub producer: KafkaLocationProducer,
    pub location_repo: Arc<dyn LocationRepository>,
    pub metadata_repo: Arc<dyn MetadataRepository>,
    pub redis: RedisStore,
    pub geocoder: LazyGeocodeService,
}

pub fn resolve_tiles_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("PMTILES_DIR")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    let local_tiles = PathBuf::from("tiles");
    if local_tiles.is_dir() {
        local_tiles
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tiles")
    }
}

pub fn build_router(state: AppState) -> Router {
    let api = Router::new()
        .route("/health", get(ingest::health))
        .route(
            "/locations",
            post(ingest::ingest_single).get(admin_api::get_locations),
        )
        .route("/locations/batch", post(ingest::ingest_batch))
        .route("/admin/config", get(admin_api::get_admin_config))
        .route("/admin/login", post(admin_api::login))
        .route("/admin/logout", post(admin_api::logout))
        .route("/devices", get(admin_api::list_devices))
        .route("/geocode/resolve", post(admin_api::resolve_geocode))
        .route("/geocode/search", get(admin_api::search_places))
        .route(
            "/geocode/reverse-point",
            get(admin_api::reverse_point_compare),
        )
        .layer(RequestBodyLimitLayer::new(2 * 1024 * 1024)) // 2 MB max payload
        .layer(RequestDecompressionLayer::new())
        .layer(CompressionLayer::new());

    let local_static = PathBuf::from("static");
    let static_dir = if local_static.is_dir() {
        local_static
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("static")
    };

    let tiles_dir = resolve_tiles_dir();
    // Serve /tiles WITHOUT CompressionLayer so HTTP 206 Partial Content byte-range
    // requests for self-hosted PMTiles work at full speed with zero interference.
    let tiles_service = Router::new()
        .nest_service("/tiles", ServeDir::new(tiles_dir))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("public, max-age=86400"),
        ));

    let web_ui = Router::new()
        .fallback_service(ServeDir::new(static_dir).append_index_html_on_directories(true))
        .layer(CompressionLayer::new());

    Router::new()
        .nest("/api/v1", api)
        .merge(tiles_service)
        .merge(web_ui)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
