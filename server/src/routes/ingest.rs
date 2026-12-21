use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use chrono::Utc;
use serde_json::json;
use tracing::error;

use crate::auth::verify_device_bearer;
use crate::models::{BatchLocationRequest, LocationEvent, LocationPointInput, SingleLocationRequest};
use crate::routes::AppState;

const MAX_BATCH_POINTS: usize = 500;

pub async fn health(State(state): State<AppState>) -> impl IntoResponse {
    let ch_ok = state.location_repo.ping().await.is_ok();
    let meta_ok = state.metadata_repo.ping().await.is_ok();
    let meta_backend = state.metadata_repo.backend_name();
    let redis_ok = state.redis.ping().await.is_ok();
    let producer = state.producer.clone();
    let kafka_ok = tokio::task::spawn_blocking(move || producer.ping().is_ok())
        .await
        .unwrap_or(false);

    let all_ok = ch_ok && meta_ok && redis_ok && kafka_ok;
    let status = if all_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };

    (
        status,
        Json(json!({
            "status": if all_ok { "ok" } else { "degraded" },
            "https": true,
            "metadata_db_backend": meta_backend,
            "components": {
                "kafka": kafka_ok,
                "clickhouse": ch_ok,
                "metadata_db": meta_ok,
                "redis": redis_ok
            }
        })),
    )
}

pub async fn ingest_single(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SingleLocationRequest>,
) -> impl IntoResponse {
    if let Err(code) = verify_device_bearer(&headers, &state.config) {
        return (code, Json(json!({ "error": "Unauthorized device token" }))).into_response();
    }

    let device_id = req.device_id.trim().to_string();
    if device_id.is_empty() || device_id.len() > 128 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid device_id" })),
        )
            .into_response();
    }

    let received_at = Utc::now();
    let point = LocationPointInput {
        latitude: req.latitude,
        longitude: req.longitude,
        accuracy: req.accuracy,
        altitude: req.altitude,
        speed: req.speed,
        heading: req.heading,
        battery_level: req.battery_level,
        recorded_at: req.recorded_at,
    };

    let event = match LocationEvent::from_input(device_id, req.device_name, point, received_at) {
        Ok(ev) => ev,
        Err(msg) => {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
        }
    };

    match state.producer.send_events(&[event]).await {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(json!({ "status": "queued", "accepted": 1 })),
        )
            .into_response(),
        Err(err) => {
            error!("Failed to enqueue location to Kafka: {err:#}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                [("Retry-After", "5")],
                Json(json!({ "error": "Queue temporarily unavailable" })),
            )
                .into_response()
        }
    }
}

pub async fn ingest_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<BatchLocationRequest>,
) -> impl IntoResponse {
    if let Err(code) = verify_device_bearer(&headers, &state.config) {
        return (code, Json(json!({ "error": "Unauthorized device token" }))).into_response();
    }

    let device_id = req.device_id.trim().to_string();
    if device_id.is_empty() || device_id.len() > 128 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid device_id" })),
        )
            .into_response();
    }

    if req.points.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "points array must not be empty" })),
        )
            .into_response();
    }

    if req.points.len() > MAX_BATCH_POINTS {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("Maximum {MAX_BATCH_POINTS} points per batch") })),
        )
            .into_response();
    }

    let received_at = Utc::now();
    let mut events = Vec::with_capacity(req.points.len());
    for pt in req.points {
        match LocationEvent::from_input(
            device_id.clone(),
            req.device_name.clone(),
            pt,
            received_at,
        ) {
            Ok(ev) => events.push(ev),
            Err(msg) => {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response();
            }
        }
    }

    let accepted = events.len();
    match state.producer.send_events(&events).await {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(json!({ "status": "queued", "accepted": accepted })),
        )
            .into_response(),
        Err(err) => {
            error!("Failed to enqueue batch to Kafka: {err:#}");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                [("Retry-After", "5")],
                Json(json!({ "error": "Queue temporarily unavailable" })),
            )
                .into_response()
        }
    }
}
