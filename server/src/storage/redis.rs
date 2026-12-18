use std::collections::HashMap;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use redis::{AsyncCommands, aio::ConnectionManager};

use crate::models::{DeviceSummary, GeocodeEntry, LocationEvent};

const DEVICE_STATE_TTL_SECS: i64 = 7 * 86_400; // 7 days
const DEVICES_LAST_SEEN_KEY: &str = "devices:last_seen";
const DEVICES_GEO_KEY: &str = "devices:geo";

#[derive(Clone)]
pub struct RedisStore {
    conn: ConnectionManager,
}

impl RedisStore {
    pub async fn connect(redis_url: &str) -> Result<Self> {
        let client = redis::Client::open(redis_url).context("Invalid REDIS_URL")?;
        let conn = ConnectionManager::new(client)
            .await
            .context("Failed to connect to Redis")?;
        Ok(Self { conn })
    }

    pub async fn ping(&self) -> Result<()> {
        let mut conn = self.conn.clone();
        let _: String = redis::cmd("PING").query_async(&mut conn).await?;
        Ok(())
    }

    /// Coalesces events per device_id and updates Redis hot state in a SINGLE pipeline.
    pub async fn update_device_states_batch(&self, events: &[LocationEvent]) -> Result<()> {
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

        let mut pipe = redis::pipe();
        for ev in latest.values() {
            let state_key = format!("device:state:{}", ev.device_id);
            pipe.cmd("HSET")
                .arg(&state_key)
                .arg("id")
                .arg(&ev.device_id)
                .arg("name")
                .arg(&ev.device_name)
                .arg("lat")
                .arg(ev.latitude)
                .arg("lng")
                .arg(ev.longitude)
                .arg("geohash")
                .arg(&ev.geohash)
                .arg("speed")
                .arg(ev.speed)
                .arg("battery")
                .arg(ev.battery_level)
                .arg("accuracy")
                .arg(ev.accuracy)
                .arg("recorded_at")
                .arg(ev.recorded_at.to_rfc3339())
                .ignore();
            pipe.cmd("EXPIRE")
                .arg(&state_key)
                .arg(DEVICE_STATE_TTL_SECS)
                .ignore();
            pipe.cmd("ZADD")
                .arg(DEVICES_LAST_SEEN_KEY)
                .arg(ev.recorded_at.timestamp())
                .arg(&ev.device_id)
                .ignore();
            // Redis GEOADD valid latitude range is [-85.05112878, 85.05112878]
            if ev.latitude.abs() <= 85.05 {
                pipe.cmd("GEOADD")
                    .arg(DEVICES_GEO_KEY)
                    .arg(ev.longitude)
                    .arg(ev.latitude)
                    .arg(&ev.device_id)
                    .ignore();
            }
        }

        let mut conn = self.conn.clone();
        pipe.query_async::<()>(&mut conn).await?;
        Ok(())
    }

    /// Reads hot device states (speed, battery, latest position) for a list of device IDs in 1 pipeline.
    pub async fn enrich_devices_with_hot_state(
        &self,
        devices: &mut [DeviceSummary],
    ) -> Result<()> {
        if devices.is_empty() {
            return Ok(());
        }

        let mut pipe = redis::pipe();
        for d in devices.iter() {
            pipe.cmd("HGETALL").arg(format!("device:state:{}", d.id));
        }

        let mut conn = self.conn.clone();
        let results: Vec<HashMap<String, String>> = pipe.query_async(&mut conn).await?;

        for (dev, map) in devices.iter_mut().zip(results.into_iter()) {
            if map.is_empty() {
                continue;
            }
            if let Some(lat) = map.get("lat").and_then(|v| v.parse::<f64>().ok()) {
                dev.last_latitude = Some(lat);
            }
            if let Some(lng) = map.get("lng").and_then(|v| v.parse::<f64>().ok()) {
                dev.last_longitude = Some(lng);
            }
            if let Some(gh) = map.get("geohash") {
                dev.last_geohash = Some(gh.clone());
            }
            if let Some(ts) = map
                .get("recorded_at")
                .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
            {
                dev.last_seen_at = Some(ts.with_timezone(&Utc));
            }
            if let Some(spd) = map.get("speed").and_then(|v| v.parse::<f32>().ok()) {
                dev.speed = Some(spd);
            }
            if let Some(bat) = map.get("battery").and_then(|v| v.parse::<i16>().ok()) {
                dev.battery_level = Some(bat);
            }
            if let Some(acc) = map.get("accuracy").and_then(|v| v.parse::<f32>().ok()) {
                dev.accuracy = Some(acc);
            }
            if dev.name.is_empty()
                && let Some(name) = map.get("name")
                && !name.is_empty()
            {
                dev.name = name.clone();
            }
        }

        Ok(())
    }

    /// L1 Geocode batch lookup via single Redis MGET.
    pub async fn mget_geocode(&self, geohashes: &[String]) -> Result<HashMap<String, GeocodeEntry>> {
        if geohashes.is_empty() {
            return Ok(HashMap::new());
        }
        let keys: Vec<String> = geohashes
            .iter()
            .map(|gh| format!("geo:addr:{gh}"))
            .collect();

        let mut conn = self.conn.clone();
        let vals: Vec<Option<String>> = redis::cmd("MGET")
            .arg(&keys)
            .query_async(&mut conn)
            .await?;

        let mut map = HashMap::new();
        for (gh, raw) in geohashes.iter().zip(vals.into_iter()) {
            if let Some(json_str) = raw
                && let Ok(entry) = serde_json::from_str::<GeocodeEntry>(&json_str)
            {
                map.insert(gh.clone(), entry);
            }
        }
        Ok(map)
    }

    /// Warms L1 Redis cache for a specific geohash key.
    pub async fn set_geocode(
        &self,
        key_geohash: &str,
        entry: &GeocodeEntry,
        ttl_days: i64,
    ) -> Result<()> {
        let key = format!("geo:addr:{key_geohash}");
        let json = serde_json::to_string(entry)?;
        let ttl_secs: u64 = if entry.is_empty {
            86_400 // 24h negative cache
        } else if ttl_days > 0 {
            (ttl_days as u64).min(30) * 86_400
        } else {
            7 * 86_400 // 7d in RAM; permanent copy stays in Postgres L2
        };

        let mut conn = self.conn.clone();
        conn.set_ex::<_, _, ()>(&key, json, ttl_secs).await?;
        Ok(())
    }

    /// Singleflight lock via Redis SET NX EX to prevent duplicate API calls.
    pub async fn try_acquire_geocode_lock(&self, geohash: &str, ttl_secs: usize) -> Result<bool> {
        let key = format!("geo:lock:{geohash}");
        let mut conn = self.conn.clone();
        let res: Option<String> = redis::cmd("SET")
            .arg(&key)
            .arg("1")
            .arg("NX")
            .arg("EX")
            .arg(ttl_secs)
            .query_async(&mut conn)
            .await?;
        Ok(res.is_some())
    }

    pub async fn release_geocode_lock(&self, geohash: &str) -> Result<()> {
        let key = format!("geo:lock:{geohash}");
        let mut conn = self.conn.clone();
        let _: i64 = conn.del(&key).await?;
        Ok(())
    }

    /// Atomically checks and increments the daily external geocode API call counter.
    /// Returns Ok(true) if within quota, Ok(false) if daily limit exceeded.
    pub async fn consume_daily_geocode_quota(&self, daily_limit: i64) -> Result<bool> {
        if daily_limit <= 0 {
            return Ok(false);
        }
        let today = Utc::now().format("%Y-%m-%d");
        let key = format!("geo:quota:{today}");
        let mut conn = self.conn.clone();
        let count: i64 = conn.incr(&key, 1).await?;
        if count == 1 {
            let _: bool = conn.expire(&key, 172_800).await?;
        }
        Ok(count <= daily_limit)
    }

    pub async fn get_daily_geocode_used(&self) -> Result<i64> {
        let today = Utc::now().format("%Y-%m-%d");
        let key = format!("geo:quota:{today}");
        let mut conn = self.conn.clone();
        let count: Option<i64> = conn.get(&key).await?;
        Ok(count.unwrap_or(0))
    }
}
