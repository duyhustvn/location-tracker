pub mod clickhouse;
pub mod postgres;
pub mod redis;

use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Utc};

use crate::models::{LocationEvent, LocationHistoryRow};

/// Storage trait for high-volume append-only location history.
/// Implemented by ClickHouseStore; decoupled so alternative backends
/// (e.g., TimescaleDB or an in-memory mock for tests) can be plugged in.
#[async_trait]
pub trait LocationRepository: Send + Sync {
    async fn insert_batch(&self, events: &[LocationEvent]) -> Result<()>;

    async fn query_history(
        &self,
        device_id: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<LocationHistoryRow>>;

    async fn ping(&self) -> Result<()>;
}
