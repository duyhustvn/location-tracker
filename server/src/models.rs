use chrono::{DateTime, Utc};
use geohash::{Coord, encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct SingleLocationRequest {
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default)]
    pub accuracy: f32,
    #[serde(default)]
    pub altitude: f32,
    #[serde(default)]
    pub speed: f32,
    #[serde(default)]
    pub heading: f32,
    #[serde(default = "default_battery")]
    pub battery_level: i16,
    #[serde(default = "Utc::now")]
    pub recorded_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BatchLocationRequest {
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    pub points: Vec<LocationPointInput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LocationPointInput {
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default)]
    pub accuracy: f32,
    #[serde(default)]
    pub altitude: f32,
    #[serde(default)]
    pub speed: f32,
    #[serde(default)]
    pub heading: f32,
    #[serde(default = "default_battery")]
    pub battery_level: i16,
    #[serde(default = "Utc::now")]
    pub recorded_at: DateTime<Utc>,
}

fn default_battery() -> i16 {
    -1
}

/// Internal Kafka message & ClickHouse insert event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocationEvent {
    pub device_id: String,
    pub device_name: String,
    pub recorded_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub latitude: f64,
    pub longitude: f64,
    pub geohash: String,
    pub accuracy: f32,
    pub altitude: f32,
    pub speed: f32,
    pub heading: f32,
    pub battery_level: i16,
}

impl LocationEvent {
    pub fn from_input(
        device_id: String,
        device_name: String,
        input: LocationPointInput,
        received_at: DateTime<Utc>,
    ) -> Result<Self, &'static str> {
        validate_coords(input.latitude, input.longitude)?;
        let gh = compute_geohash8(input.latitude, input.longitude);
        Ok(Self {
            device_id,
            device_name,
            recorded_at: input.recorded_at,
            received_at,
            latitude: input.latitude,
            longitude: input.longitude,
            geohash: gh,
            accuracy: input.accuracy,
            altitude: input.altitude,
            speed: input.speed,
            heading: input.heading,
            battery_level: input.battery_level,
        })
    }
}

pub fn validate_coords(lat: f64, lng: f64) -> Result<(), &'static str> {
    if !lat.is_finite() || !lng.is_finite() {
        return Err("Coordinates must be finite numbers");
    }
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lng) {
        return Err("Coordinates out of range (lat -90..90, lng -180..180)");
    }
    Ok(())
}

/// Encodes (lat, lng) into an 8-character geohash (~38m x 19m cell).
pub fn compute_geohash8(lat: f64, lng: f64) -> String {
    encode(Coord { x: lng, y: lat }, 8).unwrap_or_else(|_| "00000000".to_string())
}

/// Haversine distance in meters between two WGS84 coordinates.
pub fn haversine_meters(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    const R: f64 = 6_371_000.0;
    let d_lat = (lat2 - lat1).to_radians();
    let d_lng = (lng2 - lng1).to_radians();
    let a = (d_lat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (d_lng / 2.0).sin().powi(2);
    2.0 * R * a.sqrt().atan2((1.0 - a).sqrt())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceSummary {
    pub id: String,
    pub name: String,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub last_latitude: Option<f64>,
    pub last_longitude: Option<f64>,
    pub last_geohash: Option<String>,
    pub speed: Option<f32>,
    pub battery_level: Option<i16>,
    pub accuracy: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocationHistoryRow {
    pub device_id: String,
    pub recorded_at: DateTime<Utc>,
    pub received_at: DateTime<Utc>,
    pub latitude: f64,
    pub longitude: f64,
    pub geohash: String,
    pub accuracy: f32,
    pub altitude: f32,
    pub speed: f32,
    pub heading: f32,
    pub battery_level: i16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeocodeEntry {
    pub geohash: String,
    pub latitude: f64,
    pub longitude: f64,
    pub formatted_address: Option<String>,
    pub street: Option<String>,
    pub ward: Option<String>,
    pub district: Option<String>,
    pub city: Option<String>,
    pub country: Option<String>,
    pub place_id: Option<String>,
    pub provider: String,
    pub is_empty: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GeocodePointQuery {
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default)]
    pub geohash: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResolveGeocodeRequest {
    pub points: Vec<GeocodePointQuery>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolvedAddressItem {
    pub geohash: String,
    pub address: Option<String>,
    pub provider: String,
    pub cache_hit: bool,
    pub quota_exceeded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResultItem {
    pub display_name: String,
    pub name: Option<String>,
    pub latitude: f64,
    pub longitude: f64,
    pub category: Option<String>,
    pub address_type: Option<String>,
    pub provider: String,
    /// Bounding box formatted as [min_lng, min_lat, max_lng, max_lat]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extent: Option<[f64; 4]>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchEngineResult {
    pub provider: String,
    pub elapsed_ms: f64,
    pub count: usize,
    pub results: Vec<SearchResultItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl SearchEngineResult {
    pub fn clone_for_provider(&self, provider: &str) -> Self {
        Self {
            provider: provider.to_string(),
            elapsed_ms: self.elapsed_ms,
            count: self.count,
            results: self.results.clone(),
            error: self.error.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ReverseEngineResult {
    pub provider: String,
    pub elapsed_ms: f64,
    pub address: Option<String>,
    pub street: Option<String>,
    pub ward: Option<String>,
    pub district: Option<String>,
    pub city: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Parses direct coordinate inputs such as `"21.017068, 105.783863"` or `"21.017068 105.783863"`.
pub fn parse_lat_lng_query(input: &str) -> Option<(f64, f64)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = if trimmed.contains(',') {
        trimmed.split(',').map(str::trim).collect()
    } else {
        trimmed.split_whitespace().collect()
    };
    if parts.len() != 2 {
        return None;
    }
    let lat = parts[0].parse::<f64>().ok()?;
    let lng = parts[1].parse::<f64>().ok()?;
    if validate_coords(lat, lng).is_ok() {
        Some((lat, lng))
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StayPoint {
    pub start_index: usize,
    pub end_index: usize,
    pub latitude: f64,
    pub longitude: f64,
    pub geohash: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub duration_seconds: i64,
    pub address: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geohash_precision_is_8() {
        let gh = compute_geohash8(21.028511, 105.854165);
        assert_eq!(gh.len(), 8);
        assert!(gh.starts_with("w7"));
    }

    #[test]
    fn coordinate_validation_rejects_invalid() {
        assert!(validate_coords(21.0, 105.8).is_ok());
        assert!(validate_coords(91.0, 105.8).is_err());
        assert!(validate_coords(21.0, -181.0).is_err());
        assert!(validate_coords(f64::NAN, 105.8).is_err());
    }

    #[test]
    fn haversine_accuracy() {
        let d = haversine_meters(21.0285, 105.8542, 21.0285, 105.8552);
        assert!(d > 95.0 && d < 115.0);
    }

    #[test]
    fn parses_coordinate_search_queries() {
        assert_eq!(parse_lat_lng_query("21.017068, 105.783863"), Some((21.017068, 105.783863)));
        assert_eq!(parse_lat_lng_query("21.017068 105.783863"), Some((21.017068, 105.783863)));
        assert_eq!(parse_lat_lng_query("Keangnam Hanoi"), None);
        assert_eq!(parse_lat_lng_query("95.0, 105.0"), None);
    }
}
