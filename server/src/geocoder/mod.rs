pub mod google;
pub mod nominatim;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use tokio::sync::Mutex;
use tracing::warn;

use crate::config::{AppConfig, GeocoderProviderKind};
use crate::models::{
    GeocodeEntry, GeocodePointQuery, LocationHistoryRow, ResolvedAddressItem, StayPoint,
    compute_geohash8, haversine_meters,
};
use crate::storage::{MetadataRepository, redis::RedisStore};

#[async_trait]
pub trait GeocoderProvider: Send + Sync {
    fn name(&self) -> &'static str;
    async fn reverse_geocode(&self, lat: f64, lng: f64, geohash: &str) -> Result<GeocodeEntry>;
}

/// Multi-tier Lazy Reverse Geocoding Service:
/// L1: Redis MGET (`geo:addr:<geohash_8>`)
/// L2a: PostgreSQL exact geohash batch lookup
/// L2b: PostGIS spatial radius lookup (`ST_DWithin(20m)`) to eliminate cell-boundary misses
/// L3: External Provider (Google Geocoding API or OSM/Nominatim) with:
///     - Redis SETNX singleflight lock
///     - Daily quota cap (`DAILY_GEOCODE_LIMIT`)
///     - Rate limiter (`GEOCODE_RATE_LIMIT_PER_SEC`)
///     - Negative caching for ZERO_RESULTS
#[derive(Clone)]
pub struct LazyGeocodeService {
    provider: Arc<dyn GeocoderProvider>,
    metadata_repo: Arc<dyn MetadataRepository>,
    redis: RedisStore,
    daily_limit: i64,
    cache_ttl_days: i64,
    radius_meters: f64,
    min_interval: Duration,
    last_call: Arc<Mutex<Instant>>,
}

impl LazyGeocodeService {
    pub fn new(
        config: &AppConfig,
        metadata_repo: Arc<dyn MetadataRepository>,
        redis: RedisStore,
    ) -> Result<Self> {
        let provider: Arc<dyn GeocoderProvider> = match config.geocoder_provider {
            GeocoderProviderKind::Google if !config.google_maps_api_key.is_empty() => {
                Arc::new(google::GoogleGeocoder::new(config.google_maps_api_key.clone())?)
            }
            _ => Arc::new(nominatim::NominatimGeocoder::new(
                config.nominatim_url.clone(),
            )?),
        };

        let rps = config.geocode_rate_limit_per_sec.max(1);
        let min_interval = Duration::from_millis(1000 / u64::from(rps));

        Ok(Self {
            provider,
            metadata_repo,
            redis,
            daily_limit: config.daily_geocode_limit,
            cache_ttl_days: config.geocode_cache_ttl_days,
            radius_meters: config.geocode_radius_meters,
            min_interval,
            last_call: Arc::new(Mutex::new(Instant::now() - Duration::from_secs(10))),
        })
    }

    pub fn provider_name(&self) -> &'static str {
        self.provider.name()
    }

    pub fn daily_limit(&self) -> i64 {
        self.daily_limit
    }

    /// Cache-only fast path (L1 Redis -> L2a Postgres -> L2b PostGIS radius).
    /// NEVER triggers external API calls. Used by GET /api/v1/locations.
    pub async fn lookup_cached_map(
        &self,
        rows: &[LocationHistoryRow],
    ) -> HashMap<String, Option<String>> {
        let mut unique_points: HashMap<String, (f64, f64)> = HashMap::new();
        for r in rows {
            unique_points
                .entry(r.geohash.clone())
                .or_insert((r.latitude, r.longitude));
        }
        if unique_points.is_empty() {
            return HashMap::new();
        }

        let all_gh: Vec<String> = unique_points.keys().cloned().collect();
        let mut resolved: HashMap<String, Option<String>> = HashMap::new();

        // L1: Redis MGET
        let l1_hits = self.redis.mget_geocode(&all_gh).await.unwrap_or_default();
        for (gh, entry) in l1_hits {
            resolved.insert(gh, entry.formatted_address);
        }

        let miss_l1: Vec<String> = all_gh
            .into_iter()
            .filter(|gh| !resolved.contains_key(gh))
            .collect();
        if miss_l1.is_empty() {
            return resolved;
        }

        // L2a: Postgres exact geohash batch
        let l2a_hits = self
            .metadata_repo
            .get_geocode_batch(&miss_l1)
            .await
            .unwrap_or_default();
        for (gh, entry) in l2a_hits {
            let _ = self.redis.set_geocode(&gh, &entry, self.cache_ttl_days).await;
            resolved.insert(gh, entry.formatted_address);
        }

        // L2b: PostGIS nearby radius check (cap at 50 misses on read-only path to keep latency <20ms)
        let miss_l2a: Vec<String> = miss_l1
            .into_iter()
            .filter(|gh| !resolved.contains_key(gh))
            .take(50)
            .collect();

        for gh in miss_l2a {
            if let Some(&(lat, lng)) = unique_points.get(&gh)
                && let Ok(Some(nearby)) = self
                    .metadata_repo
                    .find_geocode_nearby(lat, lng, self.radius_meters)
                    .await
            {
                let _ = self
                    .redis
                    .set_geocode(&gh, &nearby, self.cache_ttl_days)
                    .await;
                resolved.insert(gh, nearby.formatted_address);
            }
        }

        resolved
    }

    /// On-Demand Lazy Reverse Geocoding (L1 -> L2a -> L2b -> Singleflight -> Quota -> L3 API).
    pub async fn resolve_points(&self, points: &[GeocodePointQuery]) -> Vec<ResolvedAddressItem> {
        let mut seen = HashSet::new();
        let mut deduped = Vec::new();
        for p in points.iter().take(100) {
            let gh = p
                .geohash
                .clone()
                .filter(|s| s.len() == 8)
                .unwrap_or_else(|| compute_geohash8(p.latitude, p.longitude));
            if seen.insert(gh.clone()) {
                deduped.push((gh, p.latitude, p.longitude));
            }
        }

        let all_gh: Vec<String> = deduped.iter().map(|(gh, _, _)| gh.clone()).collect();
        let l1_hits = self.redis.mget_geocode(&all_gh).await.unwrap_or_default();

        let miss_l1: Vec<String> = all_gh
            .iter()
            .filter(|gh| !l1_hits.contains_key(*gh))
            .cloned()
            .collect();
        let l2a_hits = self
            .metadata_repo
            .get_geocode_batch(&miss_l1)
            .await
            .unwrap_or_default();

        let mut results = Vec::with_capacity(deduped.len());

        for (gh, lat, lng) in deduped {
            // L1 hit
            if let Some(entry) = l1_hits.get(&gh) {
                results.push(ResolvedAddressItem {
                    geohash: gh,
                    address: entry.formatted_address.clone(),
                    provider: entry.provider.clone(),
                    cache_hit: true,
                    quota_exceeded: false,
                });
                continue;
            }

            // L2a hit
            if let Some(entry) = l2a_hits.get(&gh) {
                let _ = self.redis.set_geocode(&gh, entry, self.cache_ttl_days).await;
                results.push(ResolvedAddressItem {
                    geohash: gh,
                    address: entry.formatted_address.clone(),
                    provider: entry.provider.clone(),
                    cache_hit: true,
                    quota_exceeded: false,
                });
                continue;
            }

            // L2b PostGIS radius hit
            if let Ok(Some(nearby)) = self
                .metadata_repo
                .find_geocode_nearby(lat, lng, self.radius_meters)
                .await
            {
                let _ = self
                    .redis
                    .set_geocode(&gh, &nearby, self.cache_ttl_days)
                    .await;
                results.push(ResolvedAddressItem {
                    geohash: gh,
                    address: nearby.formatted_address,
                    provider: nearby.provider,
                    cache_hit: true,
                    quota_exceeded: false,
                });
                continue;
            }

            // L3: Singleflight lock
            let acquired = self
                .redis
                .try_acquire_geocode_lock(&gh, 10)
                .await
                .unwrap_or(true);
            if !acquired {
                tokio::time::sleep(Duration::from_millis(180)).await;
                if let Ok(recheck) = self.redis.mget_geocode(std::slice::from_ref(&gh)).await
                    && let Some(entry) = recheck.get(&gh)
                {
                    results.push(ResolvedAddressItem {
                        geohash: gh,
                        address: entry.formatted_address.clone(),
                        provider: entry.provider.clone(),
                        cache_hit: true,
                        quota_exceeded: false,
                    });
                    continue;
                }
            }

            // Check daily budget cap BEFORE external call
            let allowed = self
                .redis
                .consume_daily_geocode_quota(self.daily_limit)
                .await
                .unwrap_or(false);

            if !allowed {
                let _ = self.redis.release_geocode_lock(&gh).await;
                results.push(ResolvedAddressItem {
                    geohash: gh,
                    address: None,
                    provider: self.provider.name().to_string(),
                    cache_hit: false,
                    quota_exceeded: true,
                });
                continue;
            }

            // Rate limit
            self.wait_rate_limit().await;

            // External provider call
            match self.provider.reverse_geocode(lat, lng, &gh).await {
                Ok(entry) => {
                    if let Err(err) = self.metadata_repo.upsert_geocode(&entry, self.cache_ttl_days).await
                    {
                        warn!("Failed to persist geocode_cache in Postgres: {err:#}");
                    }
                    let _ = self
                        .redis
                        .set_geocode(&gh, &entry, self.cache_ttl_days)
                        .await;
                    let _ = self.redis.release_geocode_lock(&gh).await;

                    results.push(ResolvedAddressItem {
                        geohash: gh,
                        address: entry.formatted_address,
                        provider: entry.provider,
                        cache_hit: false,
                        quota_exceeded: false,
                    });
                }
                Err(err) => {
                    warn!(geohash = %gh, "Reverse geocode provider error: {err:#}");
                    let _ = self.redis.release_geocode_lock(&gh).await;
                    results.push(ResolvedAddressItem {
                        geohash: gh,
                        address: None,
                        provider: self.provider.name().to_string(),
                        cache_hit: false,
                        quota_exceeded: false,
                    });
                }
            }
        }

        results
    }

    async fn wait_rate_limit(&self) {
        let mut last = self.last_call.lock().await;
        let elapsed = last.elapsed();
        if elapsed < self.min_interval {
            tokio::time::sleep(self.min_interval - elapsed).await;
        }
        *last = Instant::now();
    }
}

/// Detects stay/stop points where a device remains within `max_radius_m` for at least `min_duration_secs`.
pub fn detect_stay_points(
    rows: &[LocationHistoryRow],
    max_radius_m: f64,
    min_duration_secs: i64,
) -> Vec<StayPoint> {
    let mut stays = Vec::new();
    let n = rows.len();
    let mut i = 0;

    while i < n {
        let anchor = &rows[i];
        let mut j = i + 1;
        while j < n {
            let d = haversine_meters(
                anchor.latitude,
                anchor.longitude,
                rows[j].latitude,
                rows[j].longitude,
            );
            if d > max_radius_m {
                break;
            }
            j += 1;
        }
        let end_idx = j - 1;
        let duration = (rows[end_idx].recorded_at - anchor.recorded_at).num_seconds();
        if end_idx > i && duration >= min_duration_secs {
            let count = (end_idx - i + 1) as f64;
            let avg_lat = rows[i..=end_idx].iter().map(|r| r.latitude).sum::<f64>() / count;
            let avg_lng = rows[i..=end_idx].iter().map(|r| r.longitude).sum::<f64>() / count;
            stays.push(StayPoint {
                start_index: i,
                end_index: end_idx,
                latitude: avg_lat,
                longitude: avg_lng,
                geohash: compute_geohash8(avg_lat, avg_lng),
                started_at: anchor.recorded_at,
                ended_at: rows[end_idx].recorded_at,
                duration_seconds: duration,
                address: anchor.address.clone(),
            });
            i = j;
        } else {
            i += 1;
        }
    }

    stays
}
