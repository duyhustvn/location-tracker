pub mod google;
pub mod nominatim;
pub mod photon;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use tokio::sync::Mutex;
use tracing::warn;

use crate::config::{AppConfig, GeocoderProviderKind};
use crate::models::{
    GeocodeEntry, GeocodePointQuery, LocationHistoryRow, ResolvedAddressItem, ReverseEngineResult,
    SearchEngineResult, SearchResultItem, StayPoint, compute_geohash8, haversine_meters,
    parse_lat_lng_query,
};
use crate::storage::{MetadataRepository, redis::RedisStore};

#[async_trait]
pub trait GeocoderProvider: Send + Sync {
    fn name(&self) -> &'static str;
    async fn reverse_geocode(&self, lat: f64, lng: f64, geohash: &str) -> Result<GeocodeEntry>;
}

#[async_trait]
pub trait PlaceSearchProvider: Send + Sync {
    fn name(&self) -> &'static str;
    async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResultItem>>;
}

/// Multi-tier Lazy Reverse Geocoding Service:
/// L1: Redis MGET (`geo:addr:<geohash_8>`)
/// L2a: Metadata DB exact geohash batch lookup (Postgres or MongoDB)
/// L2b: Spatial radius lookup (20m) to eliminate cell-boundary misses
/// L3: External Provider (Google, Nominatim, or Photon) with:
///     - Redis SETNX singleflight lock
///     - Daily quota cap (`DAILY_GEOCODE_LIMIT`)
///     - Rate limiter (`GEOCODE_RATE_LIMIT_PER_SEC`)
///     - Negative caching for ZERO_RESULTS
///
/// Also exposes dual forward search & side-by-side reverse comparison
/// between Nominatim and Photon for direct evaluation.
#[derive(Clone)]
pub struct LazyGeocodeService {
    provider: Arc<dyn GeocoderProvider>,
    nominatim_search: Arc<dyn PlaceSearchProvider>,
    photon_search: Arc<dyn PlaceSearchProvider>,
    nominatim_reverse: Arc<dyn GeocoderProvider>,
    photon_reverse: Arc<dyn GeocoderProvider>,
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
        let nominatim_client = Arc::new(nominatim::NominatimGeocoder::new(
            config.nominatim_url.clone(),
        )?);
        let photon_client = Arc::new(photon::PhotonGeocoder::new(config.photon_url.clone())?);

        let provider: Arc<dyn GeocoderProvider> = match config.geocoder_provider {
            GeocoderProviderKind::Google if !config.google_maps_api_key.is_empty() => {
                Arc::new(google::GoogleGeocoder::new(config.google_maps_api_key.clone())?)
            }
            GeocoderProviderKind::Photon => photon_client.clone(),
            _ => nominatim_client.clone(),
        };

        let rps = config.geocode_rate_limit_per_sec.max(1);
        let min_interval = Duration::from_millis(1000 / u64::from(rps));

        Ok(Self {
            provider,
            nominatim_search: nominatim_client.clone(),
            photon_search: photon_client.clone(),
            nominatim_reverse: nominatim_client,
            photon_reverse: photon_client,
            metadata_repo,
            redis,
            daily_limit: config.daily_geocode_limit,
            cache_ttl_days: config.geocode_cache_ttl_days,
            radius_meters: config.geocode_radius_meters,
            min_interval,
            last_call: Arc::new(Mutex::new(Instant::now() - Duration::from_secs(10))),
        })
    }

    pub async fn search_with_engine(
        &self,
        engine: &str,
        query: &str,
        limit: usize,
    ) -> (Option<SearchEngineResult>, Option<SearchEngineResult>) {
        // Direct lat, lng input bypasses external search engines immediately
        if let Some((lat, lng)) = parse_lat_lng_query(query) {
            let item = SearchResultItem {
                display_name: format!("Tọa độ ({lat:.6}, {lng:.6})"),
                name: Some(format!("{lat:.6}, {lng:.6}")),
                latitude: lat,
                longitude: lng,
                category: Some("coordinates".to_string()),
                address_type: Some("point".to_string()),
                provider: "coords".to_string(),
                extent: None,
            };
            let res = SearchEngineResult {
                provider: "coords".to_string(),
                elapsed_ms: 0.0,
                count: 1,
                results: vec![item],
                error: None,
            };
            return match engine {
                "photon" => (None, Some(res)),
                "nominatim" => (Some(res), None),
                _ => (Some(res.clone_for_provider("nominatim")), Some(res.clone_for_provider("photon"))),
            };
        }

        let run_one = |svc: Arc<dyn PlaceSearchProvider>, q: String, lim: usize| async move {
            let t0 = Instant::now();
            match svc.search(&q, lim).await {
                Ok(results) => {
                    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
                    SearchEngineResult {
                        provider: svc.name().to_string(),
                        elapsed_ms,
                        count: results.len(),
                        results,
                        error: None,
                    }
                }
                Err(err) => {
                    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
                    warn!(provider = svc.name(), query = %q, "Place search failed: {err:#}");
                    SearchEngineResult {
                        provider: svc.name().to_string(),
                        elapsed_ms,
                        count: 0,
                        results: Vec::new(),
                        error: Some(err.to_string()),
                    }
                }
            }
        };

        let q = query.to_string();
        match engine {
            "nominatim" => (Some(run_one(self.nominatim_search.clone(), q, limit).await), None),
            "photon" => (None, Some(run_one(self.photon_search.clone(), q, limit).await)),
            _ => {
                let (nom, pho) = tokio::join!(
                    run_one(self.nominatim_search.clone(), q.clone(), limit),
                    run_one(self.photon_search.clone(), q, limit),
                );
                (Some(nom), Some(pho))
            }
        }
    }

    pub async fn compare_reverse_point(
        &self,
        engine: &str,
        lat: f64,
        lng: f64,
    ) -> (Option<ReverseEngineResult>, Option<ReverseEngineResult>) {
        let gh = compute_geohash8(lat, lng);
        let run_one = |svc: Arc<dyn GeocoderProvider>, gh: String| async move {
            let t0 = Instant::now();
            match svc.reverse_geocode(lat, lng, &gh).await {
                Ok(entry) => {
                    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
                    ReverseEngineResult {
                        provider: svc.name().to_string(),
                        elapsed_ms,
                        address: entry.formatted_address,
                        street: entry.street,
                        ward: entry.ward,
                        district: entry.district,
                        city: entry.city,
                        error: None,
                    }
                }
                Err(err) => {
                    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0;
                    warn!(provider = svc.name(), "Compare reverse failed: {err:#}");
                    ReverseEngineResult {
                        provider: svc.name().to_string(),
                        elapsed_ms,
                        address: None,
                        street: None,
                        ward: None,
                        district: None,
                        city: None,
                        error: Some(err.to_string()),
                    }
                }
            }
        };

        match engine {
            "nominatim" => (Some(run_one(self.nominatim_reverse.clone(), gh).await), None),
            "photon" => (None, Some(run_one(self.photon_reverse.clone(), gh).await)),
            _ => {
                let (nom, pho) = tokio::join!(
                    run_one(self.nominatim_reverse.clone(), gh.clone()),
                    run_one(self.photon_reverse.clone(), gh),
                );
                (Some(nom), Some(pho))
            }
        }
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
