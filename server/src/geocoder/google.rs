use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use reqwest::Client;
use serde::Deserialize;

use crate::geocoder::GeocoderProvider;
use crate::models::GeocodeEntry;

pub struct GoogleGeocoder {
    client: Client,
    api_key: String,
}

#[derive(Deserialize)]
struct GoogleGeocodeResponse {
    status: String,
    #[serde(default)]
    results: Vec<GoogleResult>,
    error_message: Option<String>,
}

#[derive(Deserialize)]
struct GoogleResult {
    formatted_address: Option<String>,
    place_id: Option<String>,
    #[serde(default)]
    address_components: Vec<GoogleComponent>,
}

#[derive(Deserialize)]
struct GoogleComponent {
    long_name: String,
    #[serde(default)]
    types: Vec<String>,
}

impl GoogleGeocoder {
    pub fn new(api_key: String) -> Result<Self> {
        let client = Client::builder()
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .context("Failed to build Google Geocoder HTTP client")?;
        Ok(Self { client, api_key })
    }

    fn find_component(comps: &[GoogleComponent], target: &str) -> Option<String> {
        comps
            .iter()
            .find(|c| c.types.iter().any(|t| t == target))
            .map(|c| c.long_name.clone())
    }
}

#[async_trait]
impl GeocoderProvider for GoogleGeocoder {
    fn name(&self) -> &'static str {
        "google"
    }

    async fn reverse_geocode(&self, lat: f64, lng: f64, geohash: &str) -> Result<GeocodeEntry> {
        let latlng = format!("{lat:.6},{lng:.6}");
        let resp = self
            .client
            .get("https://maps.googleapis.com/maps/api/geocode/json")
            .query(&[
                ("latlng", latlng.as_str()),
                ("key", self.api_key.as_str()),
                ("language", "vi"),
            ])
            .send()
            .await
            .context("Google Geocoding API request failed")?;

        let body: GoogleGeocodeResponse = resp
            .json()
            .await
            .context("Failed to parse Google Geocoding API JSON")?;

        if body.status == "ZERO_RESULTS" {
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
                provider: "google".to_string(),
                is_empty: true,
            });
        }

        if body.status != "OK" {
            bail!(
                "Google Geocoding status {}: {}",
                body.status,
                body.error_message.unwrap_or_default()
            );
        }

        let first = body
            .results
            .into_iter()
            .next()
            .context("Google Geocoding OK but empty results")?;

        let street_num = Self::find_component(&first.address_components, "street_number");
        let route = Self::find_component(&first.address_components, "route");
        let street = match (street_num, route) {
            (Some(n), Some(r)) => Some(format!("{n} {r}")),
            (None, Some(r)) => Some(r),
            _ => None,
        };

        Ok(GeocodeEntry {
            geohash: geohash.to_string(),
            latitude: lat,
            longitude: lng,
            formatted_address: first.formatted_address,
            street,
            ward: Self::find_component(&first.address_components, "sublocality_level_1")
                .or_else(|| Self::find_component(&first.address_components, "administrative_area_level_3")),
            district: Self::find_component(&first.address_components, "administrative_area_level_2"),
            city: Self::find_component(&first.address_components, "administrative_area_level_1"),
            country: Self::find_component(&first.address_components, "country"),
            place_id: first.place_id,
            provider: "google".to_string(),
            is_empty: false,
        })
    }
}
