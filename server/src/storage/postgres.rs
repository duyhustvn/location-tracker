use std::collections::HashMap;

use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use sqlx::{PgPool, Row, postgres::PgPoolOptions};

use crate::models::{DeviceSummary, GeocodeEntry, LocationEvent};
use crate::storage::MetadataRepository;

#[derive(Clone)]
pub struct PostgresStore {
    pool: PgPool,
}

impl PostgresStore {
    pub async fn connect(database_url: &str) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(20)
            .acquire_timeout(std::time::Duration::from_secs(10))
            .connect(database_url)
            .await
            .context("Failed to connect to PostgreSQL/PostGIS")?;

        Ok(Self { pool })
    }
}

#[async_trait]
impl MetadataRepository for PostgresStore {
    fn backend_name(&self) -> &'static str {
        "postgres"
    }

    async fn ensure_schema(&self) -> Result<()> {
        let statements = [
            "CREATE EXTENSION IF NOT EXISTS postgis",
            "CREATE TABLE IF NOT EXISTS devices (
                id              TEXT PRIMARY KEY,
                name            TEXT NOT NULL DEFAULT '',
                created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                last_seen_at    TIMESTAMPTZ,
                last_latitude   DOUBLE PRECISION,
                last_longitude  DOUBLE PRECISION,
                last_geohash    VARCHAR(12)
            )",
            "CREATE INDEX IF NOT EXISTS idx_devices_last_seen ON devices (last_seen_at DESC NULLS LAST)",
            "CREATE TABLE IF NOT EXISTS geocode_cache (
                geohash           VARCHAR(12) PRIMARY KEY,
                latitude          DOUBLE PRECISION NOT NULL,
                longitude         DOUBLE PRECISION NOT NULL,
                geom              GEOMETRY(Point, 4326) NOT NULL,
                formatted_address TEXT,
                street            TEXT,
                ward              TEXT,
                district          TEXT,
                city              TEXT,
                country           TEXT,
                place_id          TEXT,
                provider          TEXT NOT NULL,
                is_empty          BOOLEAN NOT NULL DEFAULT FALSE,
                updated_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                expires_at        TIMESTAMPTZ
            )",
            "CREATE INDEX IF NOT EXISTS idx_geocode_cache_geom ON geocode_cache USING GIST (geom)",
            "CREATE INDEX IF NOT EXISTS idx_geocode_cache_expires ON geocode_cache (expires_at) WHERE expires_at IS NOT NULL",
        ];

        for stmt in statements {
            sqlx::query(stmt).execute(&self.pool).await?;
        }
        Ok(())
    }

    async fn ping(&self) -> Result<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    /// Coalesces events by device_id (keeping latest timestamp) and upserts in ONE SQL call.
    async fn batch_upsert_devices(&self, events: &[LocationEvent]) -> Result<()> {
        if events.is_empty() {
            return Ok(());
        }

        let mut latest: HashMap<&str, &LocationEvent> = HashMap::new();
        for ev in events {
            latest
                .entry(ev.device_id.as_str())
                .and_modify(|cur| {
                    if ev.recorded_at >= cur.recorded_at {
                        *cur = ev;
                    }
                })
                .or_insert(ev);
        }

        let mut ids = Vec::with_capacity(latest.len());
        let mut names = Vec::with_capacity(latest.len());
        let mut seen_ats = Vec::with_capacity(latest.len());
        let mut lats = Vec::with_capacity(latest.len());
        let mut lngs = Vec::with_capacity(latest.len());
        let mut geohashes = Vec::with_capacity(latest.len());

        for ev in latest.values() {
            ids.push(ev.device_id.clone());
            names.push(ev.device_name.clone());
            seen_ats.push(ev.recorded_at);
            lats.push(ev.latitude);
            lngs.push(ev.longitude);
            geohashes.push(ev.geohash.clone());
        }

        sqlx::query(
            "INSERT INTO devices (id, name, last_seen_at, last_latitude, last_longitude, last_geohash)
             SELECT * FROM UNNEST(
                 $1::text[],
                 $2::text[],
                 $3::timestamptz[],
                 $4::float8[],
                 $5::float8[],
                 $6::varchar[]
             )
             ON CONFLICT (id) DO UPDATE SET
                 name = CASE WHEN EXCLUDED.name <> '' THEN EXCLUDED.name ELSE devices.name END,
                 last_seen_at = GREATEST(COALESCE(devices.last_seen_at, EXCLUDED.last_seen_at), EXCLUDED.last_seen_at),
                 last_latitude = CASE
                     WHEN devices.last_seen_at IS NULL OR EXCLUDED.last_seen_at >= devices.last_seen_at
                     THEN EXCLUDED.last_latitude ELSE devices.last_latitude END,
                 last_longitude = CASE
                     WHEN devices.last_seen_at IS NULL OR EXCLUDED.last_seen_at >= devices.last_seen_at
                     THEN EXCLUDED.last_longitude ELSE devices.last_longitude END,
                 last_geohash = CASE
                     WHEN devices.last_seen_at IS NULL OR EXCLUDED.last_seen_at >= devices.last_seen_at
                     THEN EXCLUDED.last_geohash ELSE devices.last_geohash END",
        )
        .bind(&ids)
        .bind(&names)
        .bind(&seen_ats)
        .bind(&lats)
        .bind(&lngs)
        .bind(&geohashes)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    async fn list_devices(
        &self,
        search: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<DeviceSummary>> {
        let clamped_limit = limit.clamp(1, 500);
        let clamped_offset = offset.max(0);

        let rows = if let Some(q) = search.filter(|s| !s.trim().is_empty()) {
            let pattern = format!("%{}%", q.trim());
            sqlx::query(
                "SELECT id, name, last_seen_at, last_latitude, last_longitude, last_geohash
                 FROM devices
                 WHERE id ILIKE $1 OR name ILIKE $1
                 ORDER BY last_seen_at DESC NULLS LAST
                 LIMIT $2 OFFSET $3",
            )
            .bind(&pattern)
            .bind(clamped_limit)
            .bind(clamped_offset)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT id, name, last_seen_at, last_latitude, last_longitude, last_geohash
                 FROM devices
                 ORDER BY last_seen_at DESC NULLS LAST
                 LIMIT $1 OFFSET $2",
            )
            .bind(clamped_limit)
            .bind(clamped_offset)
            .fetch_all(&self.pool)
            .await?
        };

        Ok(rows
            .into_iter()
            .map(|r| DeviceSummary {
                id: r.get("id"),
                name: r.get("name"),
                last_seen_at: r.get("last_seen_at"),
                last_latitude: r.get("last_latitude"),
                last_longitude: r.get("last_longitude"),
                last_geohash: r.get("last_geohash"),
                speed: None,
                battery_level: None,
                accuracy: None,
            })
            .collect())
    }

    /// L2a: Exact geohash batch lookup in a single query.
    async fn get_geocode_batch(
        &self,
        geohashes: &[String],
    ) -> Result<HashMap<String, GeocodeEntry>> {
        if geohashes.is_empty() {
            return Ok(HashMap::new());
        }

        let rows = sqlx::query(
            "SELECT geohash, latitude, longitude, formatted_address, street, ward,
                    district, city, country, place_id, provider, is_empty
             FROM geocode_cache
             WHERE geohash = ANY($1::varchar[])
               AND (expires_at IS NULL OR expires_at > NOW())",
        )
        .bind(geohashes)
        .fetch_all(&self.pool)
        .await?;

        let mut map = HashMap::with_capacity(rows.len());
        for r in rows {
            let entry = GeocodeEntry {
                geohash: r.get("geohash"),
                latitude: r.get("latitude"),
                longitude: r.get("longitude"),
                formatted_address: r.get("formatted_address"),
                street: r.get("street"),
                ward: r.get("ward"),
                district: r.get("district"),
                city: r.get("city"),
                country: r.get("country"),
                place_id: r.get("place_id"),
                provider: r.get("provider"),
                is_empty: r.get("is_empty"),
            };
            map.insert(entry.geohash.clone(), entry);
        }
        Ok(map)
    }

    /// L2b: PostGIS spatial radius lookup (eliminates geohash cell-boundary cache misses).
    async fn find_geocode_nearby(
        &self,
        lat: f64,
        lng: f64,
        radius_meters: f64,
    ) -> Result<Option<GeocodeEntry>> {
        let row = sqlx::query(
            "SELECT geohash, latitude, longitude, formatted_address, street, ward,
                    district, city, country, place_id, provider, is_empty
             FROM geocode_cache
             WHERE (expires_at IS NULL OR expires_at > NOW())
               AND ST_DWithin(
                     geom::geography,
                     ST_SetSRID(ST_MakePoint($2, $1), 4326)::geography,
                     $3
                   )
             ORDER BY ST_Distance(
                     geom::geography,
                     ST_SetSRID(ST_MakePoint($2, $1), 4326)::geography
                   ) ASC
             LIMIT 1",
        )
        .bind(lat)
        .bind(lng)
        .bind(radius_meters)
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(|r| GeocodeEntry {
            geohash: r.get("geohash"),
            latitude: r.get("latitude"),
            longitude: r.get("longitude"),
            formatted_address: r.get("formatted_address"),
            street: r.get("street"),
            ward: r.get("ward"),
            district: r.get("district"),
            city: r.get("city"),
            country: r.get("country"),
            place_id: r.get("place_id"),
            provider: r.get("provider"),
            is_empty: r.get("is_empty"),
        }))
    }

    async fn upsert_geocode(&self, entry: &GeocodeEntry, ttl_days: i64) -> Result<()> {
        let expires_at: Option<DateTime<Utc>> = if entry.is_empty {
            Some(Utc::now() + Duration::hours(24))
        } else if ttl_days > 0 {
            Some(Utc::now() + Duration::days(ttl_days))
        } else {
            None
        };

        sqlx::query(
            "INSERT INTO geocode_cache (
                geohash, latitude, longitude, geom,
                formatted_address, street, ward, district, city, country,
                place_id, provider, is_empty, updated_at, expires_at
             )
             VALUES (
                $1, $2, $3, ST_SetSRID(ST_MakePoint($3, $2), 4326),
                $4, $5, $6, $7, $8, $9,
                $10, $11, $12, NOW(), $13
             )
             ON CONFLICT (geohash) DO UPDATE SET
                latitude = EXCLUDED.latitude,
                longitude = EXCLUDED.longitude,
                geom = EXCLUDED.geom,
                formatted_address = EXCLUDED.formatted_address,
                street = EXCLUDED.street,
                ward = EXCLUDED.ward,
                district = EXCLUDED.district,
                city = EXCLUDED.city,
                country = EXCLUDED.country,
                place_id = EXCLUDED.place_id,
                provider = EXCLUDED.provider,
                is_empty = EXCLUDED.is_empty,
                updated_at = NOW(),
                expires_at = EXCLUDED.expires_at",
        )
        .bind(&entry.geohash)
        .bind(entry.latitude)
        .bind(entry.longitude)
        .bind(&entry.formatted_address)
        .bind(&entry.street)
        .bind(&entry.ward)
        .bind(&entry.district)
        .bind(&entry.city)
        .bind(&entry.country)
        .bind(&entry.place_id)
        .bind(&entry.provider)
        .bind(entry.is_empty)
        .bind(expires_at)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    async fn export_all_devices(&self) -> Result<Vec<DeviceSummary>> {
        let rows = sqlx::query(
            "SELECT id, name, last_seen_at, last_latitude, last_longitude, last_geohash
             FROM devices",
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| DeviceSummary {
                id: r.get("id"),
                name: r.get("name"),
                last_seen_at: r.get("last_seen_at"),
                last_latitude: r.get("last_latitude"),
                last_longitude: r.get("last_longitude"),
                last_geohash: r.get("last_geohash"),
                speed: None,
                battery_level: None,
                accuracy: None,
            })
            .collect())
    }

    async fn export_all_geocodes(&self) -> Result<Vec<(GeocodeEntry, Option<DateTime<Utc>>)>> {
        let rows = sqlx::query(
            "SELECT geohash, latitude, longitude, formatted_address, street, ward,
                    district, city, country, place_id, provider, is_empty, expires_at
             FROM geocode_cache",
        )
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let entry = GeocodeEntry {
                    geohash: r.get("geohash"),
                    latitude: r.get("latitude"),
                    longitude: r.get("longitude"),
                    formatted_address: r.get("formatted_address"),
                    street: r.get("street"),
                    ward: r.get("ward"),
                    district: r.get("district"),
                    city: r.get("city"),
                    country: r.get("country"),
                    place_id: r.get("place_id"),
                    provider: r.get("provider"),
                    is_empty: r.get("is_empty"),
                };
                let exp: Option<DateTime<Utc>> = r.get("expires_at");
                (entry, exp)
            })
            .collect())
    }

    async fn import_devices(&self, devices: &[DeviceSummary]) -> Result<usize> {
        let mut count = 0;
        for d in devices {
            sqlx::query(
                "INSERT INTO devices (id, name, last_seen_at, last_latitude, last_longitude, last_geohash)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (id) DO UPDATE SET
                    name = EXCLUDED.name,
                    last_seen_at = EXCLUDED.last_seen_at,
                    last_latitude = EXCLUDED.last_latitude,
                    last_longitude = EXCLUDED.last_longitude,
                    last_geohash = EXCLUDED.last_geohash",
            )
            .bind(&d.id)
            .bind(&d.name)
            .bind(d.last_seen_at)
            .bind(d.last_latitude)
            .bind(d.last_longitude)
            .bind(&d.last_geohash)
            .execute(&self.pool)
            .await?;
            count += 1;
        }
        Ok(count)
    }

    async fn import_geocodes(
        &self,
        entries: &[(GeocodeEntry, Option<DateTime<Utc>>)],
    ) -> Result<usize> {
        let mut count = 0;
        for (entry, exp) in entries {
            sqlx::query(
                "INSERT INTO geocode_cache (
                    geohash, latitude, longitude, geom,
                    formatted_address, street, ward, district, city, country,
                    place_id, provider, is_empty, updated_at, expires_at
                 )
                 VALUES (
                    $1, $2, $3, ST_SetSRID(ST_MakePoint($3, $2), 4326),
                    $4, $5, $6, $7, $8, $9,
                    $10, $11, $12, NOW(), $13
                 )
                 ON CONFLICT (geohash) DO UPDATE SET
                    latitude = EXCLUDED.latitude,
                    longitude = EXCLUDED.longitude,
                    geom = EXCLUDED.geom,
                    formatted_address = EXCLUDED.formatted_address,
                    street = EXCLUDED.street,
                    ward = EXCLUDED.ward,
                    district = EXCLUDED.district,
                    city = EXCLUDED.city,
                    country = EXCLUDED.country,
                    place_id = EXCLUDED.place_id,
                    provider = EXCLUDED.provider,
                    is_empty = EXCLUDED.is_empty,
                    updated_at = NOW(),
                    expires_at = EXCLUDED.expires_at",
            )
            .bind(&entry.geohash)
            .bind(entry.latitude)
            .bind(entry.longitude)
            .bind(&entry.formatted_address)
            .bind(&entry.street)
            .bind(&entry.ward)
            .bind(&entry.district)
            .bind(&entry.city)
            .bind(&entry.country)
            .bind(&entry.place_id)
            .bind(&entry.provider)
            .bind(entry.is_empty)
            .bind(*exp)
            .execute(&self.pool)
            .await?;
            count += 1;
        }
        Ok(count)
    }
}
