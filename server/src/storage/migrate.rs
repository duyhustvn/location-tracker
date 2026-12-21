use std::sync::Arc;

use anyhow::{Result, bail};
use tracing::info;

use crate::config::AppConfig;
use crate::storage::{MetadataRepository, mongo::MongoStore, postgres::PostgresStore};

/// Migrates `devices` and `geocode_cache` data between PostgreSQL/PostGIS and MongoDB.
/// Usage:
///   location-server --migrate pg-to-mongo
///   location-server --migrate mongo-to-pg
pub async fn run_metadata_migration(direction: &str, config: &AppConfig) -> Result<()> {
    let pg: Arc<dyn MetadataRepository> =
        Arc::new(PostgresStore::connect(&config.database_url).await?);
    let mg: Arc<dyn MetadataRepository> =
        Arc::new(MongoStore::connect(&config.mongodb_url, &config.mongodb_db).await?);

    let (src, dst): (Arc<dyn MetadataRepository>, Arc<dyn MetadataRepository>) = match direction {
        "pg-to-mongo" => (pg, mg),
        "mongo-to-pg" => (mg, pg),
        other => bail!(
            "Unknown migration direction '{other}'. Supported values: 'pg-to-mongo', 'mongo-to-pg'"
        ),
    };

    info!(
        from = src.backend_name(),
        to = dst.backend_name(),
        "Ensuring schemas/indexes before migration..."
    );
    src.ensure_schema().await?;
    dst.ensure_schema().await?;

    let devices = src.export_all_devices().await?;
    let geocodes = src.export_all_geocodes().await?;
    info!(
        devices = devices.len(),
        geocodes = geocodes.len(),
        "Exported records from {}",
        src.backend_name()
    );

    let imported_devices = dst.import_devices(&devices).await?;
    let imported_geocodes = dst.import_geocodes(&geocodes).await?;

    info!(
        from = src.backend_name(),
        to = dst.backend_name(),
        imported_devices,
        imported_geocodes,
        "Metadata DB migration completed successfully!"
    );
    Ok(())
}
