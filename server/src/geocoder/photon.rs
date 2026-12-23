use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use reqwest::Client;
use serde::Deserialize;

use crate::geocoder::{GeocoderProvider, PlaceSearchProvider};
use crate::models::{GeocodeEntry, SearchResultItem};

pub struct PhotonGeocoder {
    client: Client,
    base_url: String,
}

#[derive(Deserialize)]
struct PhotonFeatureCollection {
    #[serde(default)]
    features: Vec<PhotonFeature>,
}

#[derive(Deserialize)]
struct PhotonFeature {
    geometry: PhotonGeometry,
    properties: PhotonProperties,
}

#[derive(Deserialize)]
struct PhotonGeometry {
    /// GeoJSON [longitude, latitude]
    coordinates: Vec<f64>,
}

#[derive(Deserialize)]
struct PhotonProperties {
    name: Option<String>,
    housenumber: Option<String>,
    street: Option<String>,
    district: Option<String>,
    locality: Option<String>,
    city: Option<String>,
    county: Option<String>,
    state: Option<String>,
    country: Option<String>,
    osm_id: Option<i64>,
    osm_key: Option<String>,
    osm_value: Option<String>,
    #[serde(rename = "type")]
    place_type: Option<String>,
    extent: Option<Vec<f64>>,
}

impl PhotonGeocoder {
    pub fn new(base_url: String) -> Result<Self> {
        let client = Client::builder()
            .user_agent("LocationTrackerServer/0.1 (self-hosted)")
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .context("Failed to build Photon HTTP client")?;

        Ok(Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }

    fn format_display_name(p: &PhotonProperties) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut push_unique = |val: &str| {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                return;
            }
            if !parts.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
                parts.push(trimmed.to_string());
            }
        };

        if let Some(name) = p.name.as_deref() {
            push_unique(name);
        }

        let street_line = match (p.housenumber.as_deref(), p.street.as_deref()) {
            (Some(h), Some(s)) if !h.trim().is_empty() && !s.trim().is_empty() => {
                Some(format!("{}, {}", h.trim(), s.trim()))
            }
            (_, Some(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
            _ => None,
        };
        if let Some(line) = street_line.as_deref() {
            push_unique(line);
        }

        for opt in [
            p.locality.as_deref(),
            p.district.as_deref(),
            p.city.as_deref(),
            p.county.as_deref(),
            p.state.as_deref(),
            p.country.as_deref(),
        ] {
            if let Some(v) = opt {
                push_unique(v);
            }
        }

        if parts.is_empty() {
            "Không rõ địa chỉ".to_string()
        } else {
            parts.join(", ")
        }
    }

    /// Photon's extent is [min_lon, max_lat, max_lon, min_lat] or [min_lon, min_lat, max_lon, max_lat].
    /// Normalize strictly to [min_lng, min_lat, max_lng, max_lat].
    fn normalize_extent(ext: Option<&[f64]>) -> Option<[f64; 4]> {
        let e = ext?;
        if e.len() != 4 || !e.iter().all(|v| v.is_finite()) {
            return None;
        }
        let min_lng = e[0].min(e[2]);
        let max_lng = e[0].max(e[2]);
        let min_lat = e[1].min(e[3]);
        let max_lat = e[1].max(e[3]);
        Some([min_lng, min_lat, max_lng, max_lat])
    }

    fn feature_to_search_item(feat: PhotonFeature) -> Option<SearchResultItem> {
        if feat.geometry.coordinates.len() < 2 {
            return None;
        }
        let lng = feat.geometry.coordinates[0];
        let lat = feat.geometry.coordinates[1];
        if !lat.is_finite() || !lng.is_finite() {
            return None;
        }
        let display_name = Self::format_display_name(&feat.properties);
        let extent = Self::normalize_extent(feat.properties.extent.as_deref());
        Some(SearchResultItem {
            display_name,
            name: feat.properties.name,
            latitude: lat,
            longitude: lng,
            category: feat.properties.osm_key,
            address_type: feat.properties.osm_value.or(feat.properties.place_type),
            provider: "photon".to_string(),
            extent,
        })
    }
}

#[async_trait]
impl GeocoderProvider for PhotonGeocoder {
    fn name(&self) -> &'static str {
        "photon"
    }

    async fn reverse_geocode(&self, lat: f64, lng: f64, geohash: &str) -> Result<GeocodeEntry> {
        let url = format!("{}/reverse", self.base_url);
        let lat_s = format!("{lat:.6}");
        let lng_s = format!("{lng:.6}");

        let resp = self
            .client
            .get(&url)
            .query(&[
                ("lat", lat_s.as_str()),
                ("lon", lng_s.as_str()),
                ("lang", "default"),
                ("limit", "1"),
            ])
            .send()
            .await
            .context("Photon reverse request failed")?;

        if !resp.status().is_success() {
            bail!("Photon HTTP {}", resp.status());
        }

        let body: PhotonFeatureCollection = resp
            .json()
            .await
            .context("Failed to parse Photon reverse JSON")?;

        let Some(first) = body.features.into_iter().next() else {
            return Ok(GeocodeEntry {
                geohash: geohash.to_string(),
                latitude: lat,
                longitude: lng,
                formatted_address: None,
                street: None,
                ward: None,
                district: None,
                city: None,
                country: None,
                place_id: None,
                provider: "photon".to_string(),
                is_empty: true,
            });
        };

        let p = first.properties;
        let formatted_address = Some(Self::format_display_name(&p));
        let street = match (p.housenumber.as_deref(), p.street.as_deref()) {
            (Some(n), Some(r)) => Some(format!("{n} {r}")),
            (None, Some(r)) => Some(r.to_string()),
            _ => None,
        };

        Ok(GeocodeEntry {
            geohash: geohash.to_string(),
            latitude: lat,
            longitude: lng,
            formatted_address,
            street,
            ward: p.locality,
            district: p.district.or(p.county),
            city: p.city.or(p.state),
            country: p.country,
            place_id: p.osm_id.map(|id| id.to_string()),
            provider: "photon".to_string(),
            is_empty: false,
        })
    }
}

#[async_trait]
impl PlaceSearchProvider for PhotonGeocoder {
    fn name(&self) -> &'static str {
        "photon"
    }

    async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResultItem>> {
        let url = format!("{}/api", self.base_url);
        let limit_s = limit.clamp(1, 10).to_string();

        let resp = self
            .client
            .get(&url)
            .query(&[
                ("q", query.trim()),
                ("lang", "default"),
                ("limit", limit_s.as_str()),
            ])
            .send()
            .await
            .context("Photon search request failed")?;

        if !resp.status().is_success() {
            bail!("Photon HTTP {}", resp.status());
        }

        let body: PhotonFeatureCollection = resp
            .json()
            .await
            .context("Failed to parse Photon search JSON")?;

        Ok(body
            .features
            .into_iter()
            .filter_map(Self::feature_to_search_item)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_photon_feature_and_normalizes_extent() {
        let raw = r#"{
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "geometry": { "type": "Point", "coordinates": [105.784186, 21.016982] },
                "properties": {
                    "name": "Keangnam Hanoi Landmark Tower",
                    "street": "Đường Phạm Hùng",
                    "district": "Phường Yên Hòa",
                    "city": "Hà Nội",
                    "country": "Việt Nam",
                    "osm_key": "building",
                    "osm_value": "commercial",
                    "extent": [105.783, 21.018, 105.785, 21.016]
                }
            }]
        }"#;
        let parsed: PhotonFeatureCollection = serde_json::from_str(raw).unwrap();
        let item = PhotonGeocoder::feature_to_search_item(parsed.features.into_iter().next().unwrap())
            .unwrap();
        assert_eq!(item.provider, "photon");
        assert!((item.latitude - 21.016982).abs() < 1e-6);
        assert!((item.longitude - 105.784186).abs() < 1e-6);
        assert_eq!(item.extent, Some([105.783, 21.016, 105.785, 21.018]));
        assert!(item.display_name.contains("Keangnam Hanoi Landmark Tower"));
        assert!(item.display_name.contains("Đường Phạm Hùng"));
        assert!(item.display_name.contains("Hà Nội"));
    }
}
