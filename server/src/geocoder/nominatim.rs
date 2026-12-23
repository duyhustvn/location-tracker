use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use reqwest::Client;
use serde::Deserialize;

use crate::geocoder::{GeocoderProvider, PlaceSearchProvider};
use crate::models::{GeocodeEntry, SearchResultItem};

pub struct NominatimGeocoder {
    client: Client,
    base_url: String,
}

#[derive(Deserialize)]
struct NominatimResponse {
    display_name: Option<String>,
    place_id: Option<i64>,
    error: Option<String>,
    address: Option<NominatimAddress>,
}

#[derive(Deserialize)]
struct NominatimSearchItem {
    display_name: Option<String>,
    name: Option<String>,
    lat: String,
    lon: String,
    category: Option<String>,
    #[serde(rename = "type")]
    place_type: Option<String>,
    /// Nominatim returns [south_lat, north_lat, west_lng, east_lng]
    boundingbox: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct NominatimAddress {
    house_number: Option<String>,
    road: Option<String>,
    suburb: Option<String>,
    quarter: Option<String>,
    city_district: Option<String>,
    county: Option<String>,
    city: Option<String>,
    state: Option<String>,
    country: Option<String>,
}

impl NominatimGeocoder {
    pub fn new(base_url: String) -> Result<Self> {
        let client = Client::builder()
            .user_agent("LocationTrackerServer/0.1 (self-hosted)")
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .context("Failed to build Nominatim HTTP client")?;

        Ok(Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }
}

#[async_trait]
impl GeocoderProvider for NominatimGeocoder {
    fn name(&self) -> &'static str {
        "nominatim"
    }

    async fn reverse_geocode(&self, lat: f64, lng: f64, geohash: &str) -> Result<GeocodeEntry> {
        let url = format!("{}/reverse", self.base_url);
        let lat_s = format!("{lat:.6}");
        let lng_s = format!("{lng:.6}");

        let resp = self
            .client
            .get(&url)
            .query(&[
                ("format", "jsonv2"),
                ("lat", lat_s.as_str()),
                ("lon", lng_s.as_str()),
                ("accept-language", "vi"),
            ])
            .send()
            .await
            .context("Nominatim request failed")?;

        if !resp.status().is_success() {
            bail!("Nominatim HTTP {}", resp.status());
        }

        let body: NominatimResponse = resp
            .json()
            .await
            .context("Failed to parse Nominatim JSON")?;

        if body.error.is_some() || body.display_name.is_none() {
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
                provider: "nominatim".to_string(),
                is_empty: true,
            });
        }

        let addr = body.address;
        let street = addr.as_ref().and_then(|a| match (&a.house_number, &a.road) {
            (Some(n), Some(r)) => Some(format!("{n} {r}")),
            (None, Some(r)) => Some(r.clone()),
            _ => None,
        });

        Ok(GeocodeEntry {
            geohash: geohash.to_string(),
            latitude: lat,
            longitude: lng,
            formatted_address: body.display_name,
            street,
            ward: addr
                .as_ref()
                .and_then(|a| a.suburb.clone().or_else(|| a.quarter.clone())),
            district: addr
                .as_ref()
                .and_then(|a| a.city_district.clone().or_else(|| a.county.clone())),
            city: addr
                .as_ref()
                .and_then(|a| a.city.clone().or_else(|| a.state.clone())),
            country: addr.as_ref().and_then(|a| a.country.clone()),
            place_id: body.place_id.map(|id| id.to_string()),
            provider: "nominatim".to_string(),
            is_empty: false,
        })
    }
}

#[async_trait]
impl PlaceSearchProvider for NominatimGeocoder {
    fn name(&self) -> &'static str {
        "nominatim"
    }

    async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResultItem>> {
        let url = format!("{}/search", self.base_url);
        let limit_s = limit.clamp(1, 10).to_string();

        let resp = self
            .client
            .get(&url)
            .query(&[
                ("format", "jsonv2"),
                ("q", query.trim()),
                ("limit", limit_s.as_str()),
                ("accept-language", "vi"),
                ("addressdetails", "1"),
            ])
            .send()
            .await
            .context("Nominatim search request failed")?;

        if !resp.status().is_success() {
            bail!("Nominatim HTTP {}", resp.status());
        }

        let body: Vec<NominatimSearchItem> = resp
            .json()
            .await
            .context("Failed to parse Nominatim search JSON")?;

        let items = body
            .into_iter()
            .filter_map(|it| {
                let lat = it.lat.parse::<f64>().ok()?;
                let lng = it.lon.parse::<f64>().ok()?;
                if !lat.is_finite() || !lng.is_finite() {
                    return None;
                }
                let extent = it.boundingbox.and_then(|bb| {
                    if bb.len() != 4 {
                        return None;
                    }
                    let south = bb[0].parse::<f64>().ok()?;
                    let north = bb[1].parse::<f64>().ok()?;
                    let west = bb[2].parse::<f64>().ok()?;
                    let east = bb[3].parse::<f64>().ok()?;
                    Some([west.min(east), south.min(north), west.max(east), south.max(north)])
                });
                let display_name = it
                    .display_name
                    .or_else(|| it.name.clone())
                    .unwrap_or_else(|| format!("{lat:.6}, {lng:.6}"));
                Some(SearchResultItem {
                    display_name,
                    name: it.name,
                    latitude: lat,
                    longitude: lng,
                    category: it.category,
                    address_type: it.place_type,
                    provider: "nominatim".to_string(),
                    extent,
                })
            })
            .collect();

        Ok(items)
    }
}
