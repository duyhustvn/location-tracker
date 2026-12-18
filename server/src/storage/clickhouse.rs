use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::config::AppConfig;
use crate::models::{LocationEvent, LocationHistoryRow};
use crate::storage::LocationRepository;

#[derive(Clone)]
pub struct ClickHouseStore {
    client: Client,
    base_url: String,
    database: String,
    user: String,
    password: String,
}

#[derive(Serialize)]
struct ChInsertRow<'a> {
    device_id: &'a str,
    recorded_at: String,
    received_at: String,
    latitude: f64,
    longitude: f64,
    geohash: &'a str,
    accuracy: f32,
    altitude: f32,
    speed: f32,
    heading: f32,
    battery_level: i16,
}

#[derive(Deserialize)]
struct ChQueryRow {
    device_id: String,
    recorded_at_iso: String,
    received_at_iso: String,
    latitude: f64,
    longitude: f64,
    geohash: String,
    accuracy: f32,
    altitude: f32,
    speed: f32,
    heading: f32,
    battery_level: i16,
}

impl ClickHouseStore {
    pub fn new(config: &AppConfig) -> Result<Self> {
        let client = Client::builder()
            .pool_max_idle_per_host(16)
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .context("Failed to build ClickHouse HTTP client")?;

        Ok(Self {
            client,
            base_url: config.clickhouse_url.trim_end_matches('/').to_string(),
            database: config.clickhouse_db.clone(),
            user: config.clickhouse_user.clone(),
            password: config.clickhouse_password.clone(),
        })
    }

    pub async fn ensure_schema(&self) -> Result<()> {
        let create_db = format!("CREATE DATABASE IF NOT EXISTS {}", self.database);
        self.exec_ddl(&create_db).await?;

        let create_table = format!(
            "CREATE TABLE IF NOT EXISTS {}.locations (
                device_id      LowCardinality(String),
                recorded_at    DateTime64(3, 'UTC') CODEC(Delta, ZSTD(1)),
                received_at    DateTime64(3, 'UTC') CODEC(Delta, ZSTD(1)),
                latitude       Float64              CODEC(Gorilla, ZSTD(1)),
                longitude      Float64              CODEC(Gorilla, ZSTD(1)),
                geohash        FixedString(8)       CODEC(ZSTD(1)),
                accuracy       Float32              CODEC(ZSTD(1)),
                altitude       Float32              CODEC(ZSTD(1)),
                speed          Float32              CODEC(ZSTD(1)),
                heading        Float32              CODEC(ZSTD(1)),
                battery_level  Int16                CODEC(ZSTD(1))
            )
            ENGINE = MergeTree
            PARTITION BY toYYYYMM(recorded_at)
            ORDER BY (device_id, recorded_at)
            TTL toDateTime(recorded_at) + INTERVAL 90 DAY DELETE
            SETTINGS index_granularity = 8192",
            self.database
        );
        self.exec_ddl(&create_table).await?;
        Ok(())
    }

    async fn exec_ddl(&self, sql: &str) -> Result<()> {
        let resp = self
            .client
            .post(&self.base_url)
            .basic_auth(&self.user, Some(&self.password))
            .body(sql.to_string())
            .send()
            .await
            .context("ClickHouse DDL request failed")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("ClickHouse DDL failed ({status}): {text}");
        }
        Ok(())
    }

    fn fmt_ch_dt(dt: DateTime<Utc>) -> String {
        dt.format("%Y-%m-%d %H:%M:%S%.3f").to_string()
    }

    fn parse_ch_dt(s: &str) -> DateTime<Utc> {
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            return dt.with_timezone(&Utc);
        }
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f") {
            return DateTime::from_naive_utc_and_offset(naive, Utc);
        }
        Utc::now()
    }
}

#[async_trait]
impl LocationRepository for ClickHouseStore {
    async fn insert_batch(&self, events: &[LocationEvent]) -> Result<()> {
        if events.is_empty() {
            return Ok(());
        }

        let mut payload = String::with_capacity(events.len() * 192);
        for ev in events {
            let gh_slice = if ev.geohash.len() >= 8 {
                &ev.geohash[..8]
            } else {
                &ev.geohash
            };
            let row = ChInsertRow {
                device_id: &ev.device_id,
                recorded_at: Self::fmt_ch_dt(ev.recorded_at),
                received_at: Self::fmt_ch_dt(ev.received_at),
                latitude: ev.latitude,
                longitude: ev.longitude,
                geohash: gh_slice,
                accuracy: ev.accuracy,
                altitude: ev.altitude,
                speed: ev.speed,
                heading: ev.heading,
                battery_level: ev.battery_level,
            };
            payload.push_str(&serde_json::to_string(&row)?);
            payload.push('\n');
        }

        let query = format!("INSERT INTO {}.locations FORMAT JSONEachRow", self.database);
        let resp = self
            .client
            .post(&self.base_url)
            .basic_auth(&self.user, Some(&self.password))
            .query(&[
                ("query", query.as_str()),
                ("date_time_input_format", "best_effort"),
            ])
            .body(payload)
            .send()
            .await
            .context("ClickHouse insert_batch request failed")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("ClickHouse insert_batch failed ({status}): {text}");
        }
        Ok(())
    }

    async fn query_history(
        &self,
        device_id: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<LocationHistoryRow>> {
        let clamped_limit = limit.clamp(1, 20_000);
        let sql = format!(
            "SELECT
                device_id,
                formatDateTime(recorded_at, '%Y-%m-%dT%H:%i:%S.%fZ', 'UTC') AS recorded_at_iso,
                formatDateTime(received_at, '%Y-%m-%dT%H:%i:%S.%fZ', 'UTC') AS received_at_iso,
                latitude,
                longitude,
                toString(geohash) AS geohash,
                accuracy,
                altitude,
                speed,
                heading,
                battery_level
             FROM {}.locations
             WHERE device_id = {{device_id:String}}
               AND recorded_at >= parseDateTime64BestEffort({{from_ts:String}}, 3, 'UTC')
               AND recorded_at <= parseDateTime64BestEffort({{to_ts:String}}, 3, 'UTC')
             ORDER BY recorded_at ASC
             LIMIT {{lim:UInt64}}
             FORMAT JSONEachRow",
            self.database
        );

        let from_str = from.to_rfc3339();
        let to_str = to.to_rfc3339();
        let lim_str = clamped_limit.to_string();

        let resp = self
            .client
            .post(&self.base_url)
            .basic_auth(&self.user, Some(&self.password))
            .query(&[
                ("param_device_id", device_id),
                ("param_from_ts", from_str.as_str()),
                ("param_to_ts", to_str.as_str()),
                ("param_lim", lim_str.as_str()),
            ])
            .body(sql)
            .send()
            .await
            .context("ClickHouse query_history request failed")?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("ClickHouse query_history failed ({status}): {text}");
        }

        let body = resp.text().await?;
        let mut rows = Vec::new();
        for line in body.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let r: ChQueryRow = serde_json::from_str(trimmed)
                .with_context(|| format!("Failed to parse ClickHouse row: {trimmed}"))?;
            rows.push(LocationHistoryRow {
                device_id: r.device_id,
                recorded_at: Self::parse_ch_dt(&r.recorded_at_iso),
                received_at: Self::parse_ch_dt(&r.received_at_iso),
                latitude: r.latitude,
                longitude: r.longitude,
                geohash: r.geohash.trim_end_matches('\0').to_string(),
                accuracy: r.accuracy,
                altitude: r.altitude,
                speed: r.speed,
                heading: r.heading,
                battery_level: r.battery_level,
                address: None,
            });
        }
        Ok(rows)
    }

    async fn ping(&self) -> Result<()> {
        let resp = self
            .client
            .get(format!("{}/ping", self.base_url))
            .send()
            .await
            .context("ClickHouse ping failed")?;
        if !resp.status().is_success() {
            bail!("ClickHouse ping returned {}", resp.status());
        }
        Ok(())
    }
}
