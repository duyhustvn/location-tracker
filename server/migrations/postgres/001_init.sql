CREATE EXTENSION IF NOT EXISTS postgis;

-- Device metadata table (hot state lives in Redis; Worker batch-upserts here)
CREATE TABLE IF NOT EXISTS devices (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL DEFAULT '',
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_seen_at    TIMESTAMPTZ,
    last_latitude   DOUBLE PRECISION,
    last_longitude  DOUBLE PRECISION,
    last_geohash    VARCHAR(12)
);

CREATE INDEX IF NOT EXISTS idx_devices_last_seen ON devices (last_seen_at DESC NULLS LAST);

-- Spatial Reverse Geocoding Cache (L2 cache behind Redis L1)
-- Supports exact geohash-8 lookup (L2a) AND PostGIS ST_DWithin(20m) radius lookup (L2b)
-- to eliminate geohash boundary cache misses.
CREATE TABLE IF NOT EXISTS geocode_cache (
    geohash           VARCHAR(12) PRIMARY KEY,
    latitude          DOUBLE PRECISION NOT NULL,
    longitude         DOUBLE PRECISION NOT NULL,
    geom              GEOMETRY(Point, 4326) NOT NULL,
    formatted_address TEXT,
    street            TEXT,
    ward              TEXT,
    district          TEXT,
    city              TEXT,
    country           TEXT,
    place_id          TEXT,
    provider          TEXT NOT NULL,
    is_empty          BOOLEAN NOT NULL DEFAULT FALSE,
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at        TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_geocode_cache_geom ON geocode_cache USING GIST (geom);
CREATE INDEX IF NOT EXISTS idx_geocode_cache_expires ON geocode_cache (expires_at) WHERE expires_at IS NOT NULL;
