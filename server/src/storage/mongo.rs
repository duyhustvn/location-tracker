use std::collections::HashMap;

use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use mongodb::bson::{DateTime as BsonDateTime, Document, doc, to_bson};
use mongodb::options::{IndexOptions, ReplaceOptions, UpdateOptions};
use mongodb::{Client, Collection, Database, IndexModel};
use serde::{Deserialize, Serialize};

use crate::models::{DeviceSummary, GeocodeEntry, LocationEvent};
use crate::storage::MetadataRepository;

#[derive(Clone)]
pub struct MongoStore {
    db: Database,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MongoDeviceDoc {
    #[serde(rename = "_id")]
    id: String,
    name: String,
    created_at: BsonDateTime,
    last_seen_at: Option<BsonDateTime>,
    last_latitude: Option<f64>,
    last_longitude: Option<f64>,
    last_geohash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GeoJsonPoint {
    #[serde(rename = "type")]
    geo_type: String,
    coordinates: [f64; 2], // [longitude, latitude] per GeoJSON RFC 7946
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MongoGeocodeDoc {
    #[serde(rename = "_id")]
    geohash: String,
    latitude: f64,
    longitude: f64,
    location: GeoJsonPoint,
    formatted_address: Option<String>,
    street: Option<String>,
    ward: Option<String>,
    district: Option<String>,
    city: Option<String>,
    country: Option<String>,
    place_id: Option<String>,
    provider: String,
    is_empty: bool,
    updated_at: BsonDateTime,
    expires_at: Option<BsonDateTime>,
}

impl MongoStore {
    pub async fn connect(mongodb_url: &str, db_name: &str) -> Result<Self> {
        let client = Client::with_uri_str(mongodb_url)
            .await
            .context("Failed to create MongoDB client")?;
        let db = client.database(db_name);
        db.run_command(doc! { "ping": 1 })
            .await
            .context("Failed to ping MongoDB")?;
        Ok(Self { db })
    }

    fn devices_col(&self) -> Collection<MongoDeviceDoc> {
        self.db.collection::<MongoDeviceDoc>("devices")
    }

    fn geocode_col(&self) -> Collection<MongoGeocodeDoc> {
        self.db.collection::<MongoGeocodeDoc>("geocode_cache")
    }

    fn to_bson_dt(dt: DateTime<Utc>) -> BsonDateTime {
        BsonDateTime::from_millis(dt.timestamp_millis())
    }

    fn from_bson_dt(dt: BsonDateTime) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(dt.timestamp_millis()).unwrap_or_else(Utc::now)
    }

    fn doc_to_geocode(d: MongoGeocodeDoc) -> GeocodeEntry {
        GeocodeEntry {
            geohash: d.geohash,
            latitude: d.latitude,
            longitude: d.longitude,
            formatted_address: d.formatted_address,
            street: d.street,
            ward: d.ward,
            district: d.district,
            city: d.city,
            country: d.country,
            place_id: d.place_id,
            provider: d.provider,
            is_empty: d.is_empty,
        }
    }

    fn doc_to_device(d: MongoDeviceDoc) -> DeviceSummary {
        DeviceSummary {
            id: d.id,
            name: d.name,
            last_seen_at: d.last_seen_at.map(Self::from_bson_dt),
            last_latitude: d.last_latitude,
            last_longitude: d.last_longitude,
            last_geohash: d.last_geohash,
            speed: None,
            battery_level: None,
            accuracy: None,
        }
    }
}

#[async_trait]
impl MetadataRepository for MongoStore {
    fn backend_name(&self) -> &'static str {
        "mongodb"
    }

    async fn ensure_schema(&self) -> Result<()> {
        // 1. devices: index on last_seen_at DESC for sidebar listing
        let dev_idx = IndexModel::builder()
            .keys(doc! { "last_seen_at": -1 })
            .options(IndexOptions::builder().name("idx_devices_last_seen".to_string()).build())
            .build();
        self.devices_col().create_index(dev_idx).await?;

        // 2. geocode_cache: 2dsphere geospatial index for L2b $nearSphere radius lookup
        let geo_idx = IndexModel::builder()
            .keys(doc! { "location": "2dsphere" })
            .options(IndexOptions::builder().name("idx_geocode_cache_2dsphere".to_string()).build())
            .build();
        self.geocode_col().create_index(geo_idx).await?;

        // 3. geocode_cache: TTL index auto-expiring docs at expires_at (0s delay)
        let ttl_idx = IndexModel::builder()
            .keys(doc! { "expires_at": 1 })
            .options(
                IndexOptions::builder()
                    .name("idx_geocode_cache_ttl".to_string())
                    .expire_after(std::time::Duration::from_secs(0))
                    .build(),
            )
            .build();
        self.geocode_col().create_index(ttl_idx).await?;

        Ok(())
    }

    async fn ping(&self) -> Result<()> {
        self.db.run_command(doc! { "ping": 1 }).await?;
        Ok(())
    }

    async fn batch_upsert_devices(&self, events: &[LocationEvent]) -> Result<()> {
        if events.is_empty() {
            return Ok(());
        }

        // Coalesce duplicates per device_id keeping latest recorded_at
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

        let col = self.db.collection::<Document>("devices");
        let now_bson = Self::to_bson_dt(Utc::now());
        let opts = UpdateOptions::builder().upsert(true).build();

        for ev in latest.values() {
            let mut set_doc = doc! {
                "last_seen_at": Self::to_bson_dt(ev.recorded_at),
                "last_latitude": ev.latitude,
                "last_longitude": ev.longitude,
                "last_geohash": &ev.geohash,
            };
            let mut set_on_insert = doc! {
                "created_at": now_bson,
            };
            if !ev.device_name.is_empty() {
                set_doc.insert("name", &ev.device_name);
            } else {
                set_on_insert.insert("name", "");
            }

            col.update_one(
                doc! { "_id": &ev.device_id },
                doc! {
                    "$set": set_doc,
                    "$setOnInsert": set_on_insert,
                },
            )
            .with_options(opts.clone())
            .await?;
        }
        Ok(())
    }

    async fn list_devices(
        &self,
        search: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<DeviceSummary>> {
        use futures::TryStreamExt;

        let clamped_limit = limit.clamp(1, 500);
        let clamped_offset = offset.max(0) as u64;

        let filter = if let Some(q) = search.filter(|s| !s.trim().is_empty()) {
            let escaped = regex_escape(q.trim());
            doc! {
                "$or": [
                    { "_id": { "$regex": &escaped, "$options": "i" } },
                    { "name": { "$regex": &escaped, "$options": "i" } },
                ]
            }
        } else {
            doc! {}
        };

        let mut cursor = self
            .devices_col()
            .find(filter)
            .sort(doc! { "last_seen_at": -1 })
            .skip(clamped_offset)
            .limit(clamped_limit)
            .await?;

        let mut out = Vec::new();
        while let Some(d) = cursor.try_next().await? {
            out.push(Self::doc_to_device(d));
        }
        Ok(out)
    }

    /// L2a: Exact geohash batch lookup using `$in`.
    async fn get_geocode_batch(
        &self,
        geohashes: &[String],
    ) -> Result<HashMap<String, GeocodeEntry>> {
        use futures::TryStreamExt;

        if geohashes.is_empty() {
            return Ok(HashMap::new());
        }

        let now = Self::to_bson_dt(Utc::now());
        let filter = doc! {
            "_id": { "$in": geohashes },
            "$or": [
                { "expires_at": null },
                { "expires_at": { "$gt": now } },
            ],
        };

        let mut cursor = self.geocode_col().find(filter).await?;
        let mut map = HashMap::new();
        while let Some(d) = cursor.try_next().await? {
            let entry = Self::doc_to_geocode(d);
            map.insert(entry.geohash.clone(), entry);
        }
        Ok(map)
    }

    /// L2b: Spatial radius lookup using MongoDB 2dsphere `$nearSphere` (returns nearest first!).
    async fn find_geocode_nearby(
        &self,
        lat: f64,
        lng: f64,
        radius_meters: f64,
    ) -> Result<Option<GeocodeEntry>> {
        use futures::TryStreamExt;

        let now = Self::to_bson_dt(Utc::now());
        let filter = doc! {
            "location": {
                "$nearSphere": {
                    "$geometry": {
                        "type": "Point",
                        "coordinates": [lng, lat],
                    },
                    "$maxDistance": radius_meters,
                }
            },
            "$or": [
                { "expires_at": null },
                { "expires_at": { "$gt": now } },
            ],
        };

        let mut cursor = self.geocode_col().find(filter).limit(1).await?;
        if let Some(d) = cursor.try_next().await? {
            Ok(Some(Self::doc_to_geocode(d)))
        } else {
            Ok(None)
        }
    }

    async fn upsert_geocode(&self, entry: &GeocodeEntry, ttl_days: i64) -> Result<()> {
        let expires_at = if entry.is_empty {
            Some(Self::to_bson_dt(Utc::now() + Duration::hours(24)))
        } else if ttl_days > 0 {
            Some(Self::to_bson_dt(Utc::now() + Duration::days(ttl_days)))
        } else {
            None
        };

        let doc_val = MongoGeocodeDoc {
            geohash: entry.geohash.clone(),
            latitude: entry.latitude,
            longitude: entry.longitude,
            location: GeoJsonPoint {
                geo_type: "Point".to_string(),
                coordinates: [entry.longitude, entry.latitude],
            },
            formatted_address: entry.formatted_address.clone(),
            street: entry.street.clone(),
            ward: entry.ward.clone(),
            district: entry.district.clone(),
            city: entry.city.clone(),
            country: entry.country.clone(),
            place_id: entry.place_id.clone(),
            provider: entry.provider.clone(),
            is_empty: entry.is_empty,
            updated_at: Self::to_bson_dt(Utc::now()),
            expires_at,
        };

        let opts = ReplaceOptions::builder().upsert(true).build();
        self.geocode_col()
            .replace_one(doc! { "_id": &entry.geohash }, doc_val)
            .with_options(opts)
            .await?;
        Ok(())
    }

    async fn export_all_devices(&self) -> Result<Vec<DeviceSummary>> {
        use futures::TryStreamExt;

        let mut cursor = self.devices_col().find(doc! {}).await?;
        let mut out = Vec::new();
        while let Some(d) = cursor.try_next().await? {
            out.push(Self::doc_to_device(d));
        }
        Ok(out)
    }

    async fn export_all_geocodes(&self) -> Result<Vec<(GeocodeEntry, Option<DateTime<Utc>>)>> {
        use futures::TryStreamExt;

        let mut cursor = self.geocode_col().find(doc! {}).await?;
        let mut out = Vec::new();
        while let Some(d) = cursor.try_next().await? {
            let exp = d.expires_at.map(Self::from_bson_dt);
            out.push((Self::doc_to_geocode(d), exp));
        }
        Ok(out)
    }

    async fn import_devices(&self, devices: &[DeviceSummary]) -> Result<usize> {
        let col = self.db.collection::<Document>("devices");
        let now = Self::to_bson_dt(Utc::now());
        let opts = UpdateOptions::builder().upsert(true).build();
        let mut count = 0;

        for d in devices {
            let set_doc = doc! {
                "name": &d.name,
                "last_seen_at": to_bson(&d.last_seen_at.map(Self::to_bson_dt))?,
                "last_latitude": d.last_latitude,
                "last_longitude": d.last_longitude,
                "last_geohash": &d.last_geohash,
            };
            col.update_one(
                doc! { "_id": &d.id },
                doc! { "$set": set_doc, "$setOnInsert": { "created_at": now } },
            )
            .with_options(opts.clone())
            .await?;
            count += 1;
        }
        Ok(count)
    }

    async fn import_geocodes(
        &self,
        entries: &[(GeocodeEntry, Option<DateTime<Utc>>)],
    ) -> Result<usize> {
        let opts = ReplaceOptions::builder().upsert(true).build();
        let mut count = 0;

        for (entry, exp) in entries {
            let doc_val = MongoGeocodeDoc {
                geohash: entry.geohash.clone(),
                latitude: entry.latitude,
                longitude: entry.longitude,
                location: GeoJsonPoint {
                    geo_type: "Point".to_string(),
                    coordinates: [entry.longitude, entry.latitude],
                },
                formatted_address: entry.formatted_address.clone(),
                street: entry.street.clone(),
                ward: entry.ward.clone(),
                district: entry.district.clone(),
                city: entry.city.clone(),
                country: entry.country.clone(),
                place_id: entry.place_id.clone(),
                provider: entry.provider.clone(),
                is_empty: entry.is_empty,
                updated_at: Self::to_bson_dt(Utc::now()),
                expires_at: exp.map(Self::to_bson_dt),
            };
            self.geocode_col()
                .replace_one(doc! { "_id": &entry.geohash }, doc_val)
                .with_options(opts.clone())
                .await?;
            count += 1;
        }
        Ok(count)
    }
}

fn regex_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        if "\\.+*?^$()[]{}|".contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}
