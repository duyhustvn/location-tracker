use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use reqwest::Client;
use serde::Deserialize;

use crate::geocoder::GeocoderProvider;
use crate::models::GeocodeEntry;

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
