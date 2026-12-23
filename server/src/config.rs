use std::env;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunMode {
    All,
    Ingest,
    Worker,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeocoderProviderKind {
    Google,
    Nominatim,
    Photon,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataDbBackend {
    Postgres,
    MongoDb,
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub bind_addr: String,
    pub tls_cert_path: String,
    pub tls_key_path: String,
    pub run_mode: RunMode,

    // Auth
    pub auth_enabled: bool,
    pub device_api_token: String,
    pub admin_username: String,
    pub admin_password: String,
    pub admin_session_secret: String,

    // Kafka
    pub kafka_brokers: String,
    pub kafka_topic: String,
    pub kafka_group_id: String,
    pub batch_max_size: usize,
    pub batch_flush_interval_ms: u64,

    // ClickHouse
    pub clickhouse_url: String,
    pub clickhouse_db: String,
    pub clickhouse_user: String,
    pub clickhouse_password: String,

    // Metadata & Spatial Geocode DB (Repository Pattern: postgres | mongodb)
    pub metadata_db_backend: MetadataDbBackend,
    pub database_url: String,
    pub mongodb_url: String,
    pub mongodb_db: String,

    // Redis
    pub redis_url: String,

    // Maps, Forward Search & Reverse Geocoding
    pub google_maps_api_key: String,
    pub geocoder_provider: GeocoderProviderKind,
    pub search_provider: String,
    pub nominatim_url: String,
    pub photon_url: String,
    pub daily_geocode_limit: i64,
    pub geocode_cache_ttl_days: i64,
    pub geocode_radius_meters: f64,
    pub geocode_rate_limit_per_sec: u32,
}

impl AppConfig {
    pub fn from_env() -> Self {
        let run_mode = match env_or("RUN_MODE", "all").to_lowercase().as_str() {
            "ingest" => RunMode::Ingest,
            "worker" => RunMode::Worker,
            _ => RunMode::All,
        };

        let geocoder_provider = match env_or("GEOCODER_PROVIDER", "nominatim").to_lowercase().as_str() {
            "google" => GeocoderProviderKind::Google,
            "photon" => GeocoderProviderKind::Photon,
            _ => GeocoderProviderKind::Nominatim,
        };

        let search_provider = match env_or("SEARCH_PROVIDER", "both").to_lowercase().as_str() {
            "nominatim" => "nominatim".to_string(),
            "photon" => "photon".to_string(),
            _ => "both".to_string(),
        };

        let metadata_db_backend = match env_or("METADATA_DB_BACKEND", "postgres")
            .to_lowercase()
            .as_str()
        {
            "mongo" | "mongodb" => MetadataDbBackend::MongoDb,
            _ => MetadataDbBackend::Postgres,
        };

        Self {
            bind_addr: env_or("BIND_ADDR", "0.0.0.0:8443"),
            tls_cert_path: env_or("TLS_CERT_PATH", "./certs/server.pem"),
            tls_key_path: env_or("TLS_KEY_PATH", "./certs/server.key"),
            run_mode,

            auth_enabled: env_or("AUTH_ENABLED", "true").to_lowercase() != "false",
            device_api_token: env_or("DEVICE_API_TOKEN", "change-me-super-secret-device-token"),
            admin_username: env_or("ADMIN_USERNAME", "admin"),
            admin_password: env_or("ADMIN_PASSWORD", "admin123"),
            admin_session_secret: env_or(
                "ADMIN_SESSION_SECRET",
                "change-me-session-secret-32-bytes-minimum",
            ),

            kafka_brokers: env_or("KAFKA_BROKERS", "127.0.0.1:9092"),
            kafka_topic: env_or("KAFKA_TOPIC", "locations.raw"),
            kafka_group_id: env_or("KAFKA_GROUP_ID", "location-flusher-v1"),
            batch_max_size: env_or("BATCH_MAX_SIZE", "5000").parse().unwrap_or(5000),
            batch_flush_interval_ms: env_or("BATCH_FLUSH_INTERVAL_MS", "1000")
                .parse()
                .unwrap_or(1000),

            clickhouse_url: env_or("CLICKHOUSE_URL", "http://127.0.0.1:8123"),
            clickhouse_db: env_or("CLICKHOUSE_DB", "location_tracker"),
            clickhouse_user: env_or("CLICKHOUSE_USER", "tracker"),
            clickhouse_password: env_or("CLICKHOUSE_PASSWORD", "tracker_password"),

            metadata_db_backend,
            database_url: env_or(
                "DATABASE_URL",
                "postgres://tracker:tracker_password@127.0.0.1:5432/location_tracker",
            ),
            mongodb_url: env_or("MONGODB_URL", "mongodb://127.0.0.1:27027"),
            mongodb_db: env_or("MONGODB_DB", "location_tracker"),

            redis_url: env_or("REDIS_URL", "redis://127.0.0.1:6379"),

            google_maps_api_key: env::var("GOOGLE_MAPS_API_KEY").unwrap_or_default(),
            geocoder_provider,
            search_provider,
            nominatim_url: env_or("NOMINATIM_URL", "https://nominatim.openstreetmap.org"),
            photon_url: env_or("PHOTON_URL", "https://photon.komoot.io"),
            daily_geocode_limit: env_or("DAILY_GEOCODE_LIMIT", "2000").parse().unwrap_or(2000),
            geocode_cache_ttl_days: env_or("GEOCODE_CACHE_TTL_DAYS", "30")
                .parse()
                .unwrap_or(30),
            geocode_radius_meters: env_or("GEOCODE_RADIUS_METERS", "20.0")
                .parse()
                .unwrap_or(20.0),
            geocode_rate_limit_per_sec: env_or("GEOCODE_RATE_LIMIT_PER_SEC", "5")
                .parse()
                .unwrap_or(5),
        }
    }
}

fn env_or(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}
