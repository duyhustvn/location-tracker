pub mod clickhouse;
pub mod migrate;
pub mod mongo;
pub mod postgres;
pub mod redis;

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Utc};

use crate::config::{AppConfig, MetadataDbBackend};
use crate::models::{DeviceSummary, GeocodeEntry, LocationEvent, LocationHistoryRow};

/// Storage trait for high-volume append-only location history (ClickHouse).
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

/// Repository Pattern for Device metadata & Spatial Reverse Geocode Cache (L2).
/// Business logic (KafkaBatchWorker, LazyGeocodeService, HTTP routes) depends ONLY
/// on this trait — never on PostgreSQL or MongoDB directly.
#[async_trait]
pub trait MetadataRepository: Send + Sync {
    fn backend_name(&self) -> &'static str;

    async fn ensure_schema(&self) -> Result<()>;

    async fn ping(&self) -> Result<()>;

    async fn batch_upsert_devices(&self, events: &[LocationEvent]) -> Result<()>;

    async fn list_devices(
        &self,
        search: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<DeviceSummary>>;

    /// L2a: Exact geohash batch lookup.
    async fn get_geocode_batch(
        &self,
        geohashes: &[String],
    ) -> Result<HashMap<String, GeocodeEntry>>;

    /// L2b: Spatial radius lookup (PostGIS ST_DWithin or MongoDB 2dsphere $nearSphere).
    async fn find_geocode_nearby(
        &self,
        lat: f64,
        lng: f64,
        radius_meters: f64,
    ) -> Result<Option<GeocodeEntry>>;

    async fn upsert_geocode(&self, entry: &GeocodeEntry, ttl_days: i64) -> Result<()>;

    /// Full export helpers used by the built-in DB migrator (`pg-to-mongo` / `mongo-to-pg`).
    async fn export_all_devices(&self) -> Result<Vec<DeviceSummary>>;
    async fn export_all_geocodes(&self) -> Result<Vec<(GeocodeEntry, Option<DateTime<Utc>>)>>;
    async fn import_devices(&self, devices: &[DeviceSummary]) -> Result<usize>;
    async fn import_geocodes(
        &self,
        entries: &[(GeocodeEntry, Option<DateTime<Utc>>)],
    ) -> Result<usize>;
}

/// Factory: instantiates the configured MetadataRepository backend (`postgres` or `mongodb`).
pub async fn create_metadata_repository(config: &AppConfig) -> Result<Arc<dyn MetadataRepository>> {
    let repo: Arc<dyn MetadataRepository> = match config.metadata_db_backend {
        MetadataDbBackend::Postgres => {
            let pg = postgres::PostgresStore::connect(&config.database_url).await?;
            Arc::new(pg)
        }
        MetadataDbBackend::MongoDb => {
            let mg = mongo::MongoStore::connect(&config.mongodb_url, &config.mongodb_db).await?;
            Arc::new(mg)
        }
    };
    repo.ensure_schema().await?;
    Ok(repo)
}
