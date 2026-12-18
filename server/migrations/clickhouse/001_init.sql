CREATE DATABASE IF NOT EXISTS location_tracker;

-- High-throughput append-only location history table (scale 400k -> >1M users)
-- Compression codecs yield ~8-12 bytes/row on typical GPS tracks.
-- Retention TTL defaults to 90 days; adjust to 30 DAY / 180 DAY / 365 DAY
-- or attach an S3/MinIO Storage Policy for multi-year tiered storage:
--   TTL recorded_at + INTERVAL 30 DAY TO VOLUME 's3_cold',
--       recorded_at + INTERVAL 365 DAY DELETE
CREATE TABLE IF NOT EXISTS location_tracker.locations
(
    device_id      LowCardinality(String),
    recorded_at    DateTime64(3, 'UTC') CODEC(Delta, ZSTD(1)),
    received_at    DateTime64(3, 'UTC') CODEC(Delta, ZSTD(1)),
    latitude       Float64              CODEC(Gorilla, ZSTD(1)),
    longitude      Float64              CODEC(Gorilla, ZSTD(1)),
    geohash        FixedString(8)       CODEC(ZSTD(1)),
    accuracy       Float32              CODEC(ZSTD(1)),
    altitude       Float32              CODEC(ZSTD(1)),
    speed          Float32              CODEC(ZSTD(1)),
    heading        Float32              CODEC(ZSTD(1)),
    battery_level  Int16                CODEC(ZSTD(1))
)
ENGINE = MergeTree
PARTITION BY toYYYYMM(recorded_at)
ORDER BY (device_id, recorded_at)
TTL toDateTime(recorded_at) + INTERVAL 90 DAY DELETE
SETTINGS index_granularity = 8192;
