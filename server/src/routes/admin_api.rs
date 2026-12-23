use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::json;
use tracing::error;

use crate::auth::{
    ADMIN_COOKIE_NAME, constant_time_eq, create_admin_session_token, verify_admin_session,
};
use crate::geocoder::detect_stay_points;
use crate::models::{ResolveGeocodeRequest, validate_coords};
use crate::routes::AppState;

#[derive(Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Deserialize)]
pub struct DeviceListQuery {
    pub search: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Deserialize)]
pub struct LocationHistoryQuery {
    pub device_id: String,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    pub limit: Option<usize>,
}

#[derive(Deserialize)]
pub struct PlaceSearchQuery {
    pub q: String,
    pub engine: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Deserialize)]
pub struct ReversePointQuery {
    pub lat: f64,
    pub lng: f64,
    pub engine: Option<String>,
}

pub async fn get_admin_config(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let authenticated = verify_admin_session(&headers, &state.config).is_ok();
    let quota_used = state.redis.get_daily_geocode_used().await.unwrap_or(0);

    let maps_key = if authenticated {
        state.config.google_maps_api_key.clone()
    } else {
        String::new()
    };

    let pmtiles_path = crate::routes::resolve_tiles_dir().join("vietnam.pmtiles");
    let pmtiles_available = pmtiles_path.is_file();
    let nominatim_selfhosted = state.config.nominatim_url.contains("127.0.0.1")
        || state.config.nominatim_url.contains("localhost")
        || state.config.nominatim_url.contains("nominatim:");
    let photon_selfhosted = state.config.photon_url.contains("127.0.0.1")
        || state.config.photon_url.contains("localhost")
        || state.config.photon_url.contains("photon:");
    let geocoder_selfhosted = match state.geocoder.provider_name() {
        "photon" => photon_selfhosted,
        "nominatim" => nominatim_selfhosted,
        _ => false,
    };

    Json(json!({
        "auth_enabled": state.config.auth_enabled,
        "authenticated": authenticated,
        "google_maps_api_key": maps_key,
        "pmtiles_available": pmtiles_available,
        "pmtiles_url": if pmtiles_available { "/tiles/vietnam.pmtiles" } else { "" },
        "metadata_db_backend": state.metadata_repo.backend_name(),
        "geocoder_provider": state.geocoder.provider_name(),
        "geocoder_selfhosted": geocoder_selfhosted,
        "search_provider": state.config.search_provider,
        "nominatim_selfhosted": nominatim_selfhosted,
        "photon_selfhosted": photon_selfhosted,
        "daily_geocode_limit": state.geocoder.daily_limit(),
        "daily_geocode_used": quota_used,
    }))
}

pub async fn login(
    State(state): State<AppState>,
    Json(req): Json<LoginRequest>,
) -> impl IntoResponse {
    if !state.config.auth_enabled {
        return (StatusCode::OK, Json(json!({ "authenticated": true }))).into_response();
    }

    let user_ok = constant_time_eq(
        req.username.as_bytes(),
        state.config.admin_username.as_bytes(),
    );
    let pass_ok = constant_time_eq(
        req.password.as_bytes(),
        state.config.admin_password.as_bytes(),
    );

    if !user_ok || !pass_ok {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Invalid username or password" })),
        )
            .into_response();
    }

    let token = create_admin_session_token(&req.username, &state.config.admin_session_secret);
    let cookie = format!(
        "{ADMIN_COOKIE_NAME}={token}; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=86400"
    );

    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "authenticated": true, "username": req.username })),
    )
        .into_response()
}

pub async fn logout() -> impl IntoResponse {
    let cookie =
        format!("{ADMIN_COOKIE_NAME}=; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=0");
    (
        StatusCode::OK,
        [(header::SET_COOKIE, cookie)],
        Json(json!({ "authenticated": false })),
    )
}

pub async fn list_devices(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<DeviceListQuery>,
) -> impl IntoResponse {
    if let Err(code) = verify_admin_session(&headers, &state.config) {
        return (code, Json(json!({ "error": "Unauthorized" }))).into_response();
    }

    let limit = q.limit.unwrap_or(100);
    let offset = q.offset.unwrap_or(0);

    match state
        .metadata_repo
        .list_devices(q.search.as_deref(), limit, offset)
        .await
    {
        Ok(mut devices) => {
            if let Err(err) = state
                .redis
                .enrich_devices_with_hot_state(&mut devices)
                .await
            {
                error!("Redis enrich_devices_with_hot_state error: {err:#}");
            }
            (
                StatusCode::OK,
                Json(json!({ "count": devices.len(), "devices": devices })),
            )
                .into_response()
        }
        Err(err) => {
            error!(
                backend = state.metadata_repo.backend_name(),
                "Metadata DB list_devices error: {err:#}"
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Failed to fetch devices" })),
            )
                .into_response()
        }
    }
}

pub async fn get_locations(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LocationHistoryQuery>,
) -> impl IntoResponse {
    if let Err(code) = verify_admin_session(&headers, &state.config) {
        return (code, Json(json!({ "error": "Unauthorized" }))).into_response();
    }

    let to = q.to.unwrap_or_else(Utc::now);
    let from = q.from.unwrap_or_else(|| to - Duration::hours(24));
    let limit = q.limit.unwrap_or(5000);

    match state
        .location_repo
        .query_history(&q.device_id, from, to, limit)
        .await
    {
        Ok(mut rows) => {
            // Fast cache-only address enrichment (Redis MGET + Postgres ANY + PostGIS 20m)
            let cached_map = state.geocoder.lookup_cached_map(&rows).await;
            for r in &mut rows {
                if let Some(addr) = cached_map.get(&r.geohash) {
                    r.address = addr.clone();
                }
            }

            // Detect stay points (within 50m for >= 120s)
            let stay_points = detect_stay_points(&rows, 50.0, 120);
            let quota_used = state.redis.get_daily_geocode_used().await.unwrap_or(0);

            (
                StatusCode::OK,
                Json(json!({
                    "device_id": q.device_id,
                    "from": from,
                    "to": to,
                    "count": rows.len(),
                    "points": rows,
                    "stay_points": stay_points,
                    "daily_geocode_used": quota_used,
                    "daily_geocode_limit": state.geocoder.daily_limit(),
                })),
            )
                .into_response()
        }
        Err(err) => {
            error!("ClickHouse query_history error: {err:#}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Failed to query location history" })),
            )
                .into_response()
        }
    }
}

pub async fn resolve_geocode(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ResolveGeocodeRequest>,
) -> impl IntoResponse {
    if let Err(code) = verify_admin_session(&headers, &state.config) {
        return (code, Json(json!({ "error": "Unauthorized" }))).into_response();
    }

    let items = state.geocoder.resolve_points(&req.points).await;
    let quota_used = state.redis.get_daily_geocode_used().await.unwrap_or(0);

    (
        StatusCode::OK,
        Json(json!({
            "provider": state.geocoder.provider_name(),
            "items": items,
            "daily_geocode_used": quota_used,
            "daily_geocode_limit": state.geocoder.daily_limit(),
        })),
    )
        .into_response()
}

pub async fn search_places(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PlaceSearchQuery>,
) -> impl IntoResponse {
    if let Err(code) = verify_admin_session(&headers, &state.config) {
        return (code, Json(json!({ "error": "Unauthorized" }))).into_response();
    }

    let query = q.q.trim();
    if query.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Query parameter 'q' cannot be empty" })),
        )
            .into_response();
    }

    let engine = match q
        .engine
        .as_deref()
        .unwrap_or(state.config.search_provider.as_str())
        .to_lowercase()
        .as_str()
    {
        "nominatim" => "nominatim",
        "photon" => "photon",
        _ => "both",
    };
    let limit = q.limit.unwrap_or(5).clamp(1, 10);

    let (nominatim, photon) = state.geocoder.search_with_engine(engine, query, limit).await;

    (
        StatusCode::OK,
        Json(json!({
            "query": query,
            "engine": engine,
            "nominatim": nominatim,
            "photon": photon,
        })),
    )
        .into_response()
}

pub async fn reverse_point_compare(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ReversePointQuery>,
) -> impl IntoResponse {
    if let Err(code) = verify_admin_session(&headers, &state.config) {
        return (code, Json(json!({ "error": "Unauthorized" }))).into_response();
    }

    if let Err(msg) = validate_coords(q.lat, q.lng) {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
    }

    let engine = match q
        .engine
        .as_deref()
        .unwrap_or("both")
        .to_lowercase()
        .as_str()
    {
        "nominatim" => "nominatim",
        "photon" => "photon",
        _ => "both",
    };

    let (nominatim, photon) = state
        .geocoder
        .compare_reverse_point(engine, q.lat, q.lng)
        .await;

    (
        StatusCode::OK,
        Json(json!({
            "latitude": q.lat,
            "longitude": q.lng,
            "engine": engine,
            "nominatim": nominatim,
            "photon": photon,
        })),
    )
        .into_response()
}
