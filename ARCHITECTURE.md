# Tài liệu Thiết kế Kiến trúc Hệ thống Backend — Location Tracker

- **Phiên bản**: `v2.0` *(100% Self-Hosted Stack — Scale 400k → >1.000.000 thiết bị)*
- **Ngày cập nhật**: `2026-12-21`
- **Phạm vi**: Kiến trúc Backend Rust, đường dẫn dữ liệu thời gian thực (Ingestion Pipeline), cơ sở dữ liệu phân tầng nóng/lạnh, hệ thống Cache đa tầng, giải pháp bản đồ & Reverse Geocoding tự lưu trữ (Self-hosted), bảo mật truyền tải, vận hành và kết quả kiểm chứng thực tế.

---

## 1. Mục tiêu hệ thống & Bài toán quy mô (Capacity Planning)

### 1.1. Yêu cầu chức năng cốt lõi
1. Tiếp nhận tọa độ GPS định kỳ từ ứng dụng di động Android & iOS qua **HTTPS-only** (không hỗ trợ HTTP cleartext), kể cả khi thiết bị chạy nền hoặc đồng bộ bù sau khi mất mạng (Offline Queue nén Gzip).
2. Lưu trữ lịch sử tọa độ linh hoạt theo nhiều chính sách lưu giữ (**30–90 ngày**, **6 tháng–1 năm**, **nhiều năm**).
3. Cung cấp giao diện quản trị Web hiển thị vị trí hiện tại, lịch sử lộ trình, điểm dừng (Stay-points), phát lại lộ trình (Replay) và địa chỉ cụ thể theo khoảng thời gian Admin lựa chọn.
4. **Tự chủ hoàn toàn (100% Self-hosted)** về cả nền bản đồ lẫn chuyển đổi tọa độ → địa chỉ (Reverse Geocoding), tránh phụ thuộc chi phí & giới hạn lưu trữ của Google Maps Platform.

### 1.2. Ước tính tải & dung lượng (Back-of-the-Envelope)

Giả định kịch bản tải nặng nhất ở chu kỳ **1 phút/lần** *(ở chu kỳ 5 phút hoặc 10 phút, toàn bộ các con số throughput và dung lượng bên dưới giảm tương ứng 5× hoặc 10×)*:

| Quy mô thiết bị | Tần suất | Tải ghi trung bình | Peak (reconnect / đầu phút) | Số bản ghi / ngày | Dung lượng thô (~95B/row) | Dung lượng sau nén ClickHouse (~10B/row) |
| :--- | :---: | ---: | ---: | ---: | ---: | ---: |
| **400.000 user** | 1 phút/lần | ~6.670 điểm/giây | 15.000 – 25.000 điểm/giây | ~576 triệu dòng | ~55 GB/ngày | **~5,5 GB/ngày** (~165 GB/tháng) |
| **400.000 user** | 5 phút/lần | ~1.333 điểm/giây | 4.000 – 6.000 điểm/giây | ~115 triệu dòng | ~11 GB/ngày | **~1,1 GB/ngày** (~33 GB/tháng) |
| **1.000.000 user** | 1 phút/lần | ~16.667 điểm/giây | **40.000 – 60.000+ điểm/giây** | **~1,44 tỷ dòng** | ~137 GB/ngày | **~14,4 GB/ngày** (~430 GB/tháng, ~5,2 TB/năm) |

### 1.3. 4 điểm nghẽn chí mạng cần loại bỏ ngay từ kiến trúc
1. **Single-row `INSERT` contention**: 16k–60k giao dịch ghi đơn lẻ/giây làm nghẽn WAL fsync, phân mảnh B-tree index và cạn connection pool.
2. **MVCC Bloat do `UPDATE devices`**: Nếu mỗi ping đều `UPDATE devices SET last_lat=...` trực tiếp xuống RDBMS, ở mức 1 triệu thiết bị/phút sẽ tạo ra **1 triệu dead tuples/phút** gây phình bảng và lock contention.
3. **Thundering Herd**: Hàng trăm nghìn thiết bị đồng loạt bắn request vào đúng mốc giây `:00` hoặc đồng loạt kết nối lại sau sự cố mạng.
4. **Bẫy chi phí & Điều khoản Reverse Geocoding**: Gọi Google Geocoding API ($5/1.000 req) cho 1,44 tỷ điểm/ngày sẽ tốn hàng triệu USD/ngày; đồng thời Google Maps Platform ToS (§3.2.3b) cấm lưu trữ lâu dài `formatted_address` trong database.

---

## 2. Kiến trúc tổng thể (High-Level Architecture)

Hệ thống áp dụng nguyên lý **CQRS tách biệt Write Path (Ingest tốc độ cao) & Read Path (Query + Lazy Enrichment)** kết hợp **Storage Polyglot** (mỗi loại dữ liệu dùng đúng công cụ tối ưu nhất):

```mermaid
flowchart LR
    subgraph Clients["Mobile Clients (400k -> >1M Devices)"]
        App["Flutter Android / iOS\nHTTPS-Only + Custom CA\nRandom Jitter ±5% + SQLite Queue\nGzip Batch"]
    end

    subgraph Edge["Rust Backend (Axum + Rustls HTTPS-Only)"]
        Ingest["Ingest API (RUN_MODE=ingest|all)\nAuth Bearer + Validate + Geohash-8\n-> 202 Accepted"]
        Query["Admin Query & Lazy Geocode API\nCookie Session + Stay-point Detector"]
        Static["Static Web UI & Self-hosted Map\nMapLibre / Leaflet 2D + /tiles/vietnam.pmtiles"]
    end

    subgraph Streaming["Durable Queue & Batching"]
        Kafka[("Apache Kafka (KRaft)\nTopic: locations.raw\nPartition by device_id, LZ4")]
        Worker["Rust Batch Flusher Worker\n(RUN_MODE=worker|all)\nGom 5.000 điểm hoặc 1s"]
    end

    subgraph Data["Storage Layer (Tách nóng / lạnh / không gian)"]
        CH[("ClickHouse\nlocations (MergeTree)\n~10B/row, TTL & S3 Tier")]
        PG[("PostgreSQL + PostGIS\ndevices & geocode_cache\nGiST Spatial Index")]
        Redis[("Redis (allkeys-lru)\nHot Device State + L1 Geocode\n+ SETNX Lock + Daily Quota")]
    end

    subgraph Geo["Self-Hosted Geocoding"]
        Nom["Self-hosted Nominatim (VN)\n127.0.0.1:8080 ($0, ODbL)"]
    end

    App -- "HTTPS POST (Gzip)" --> Ingest
    Ingest -- "Async Produce" --> Kafka
    Kafka -- "Consume Batch (Manual Commit)" --> Worker
    Worker -- "HTTP JSONEachRow Bulk Insert" --> CH
    Worker -- "1 Pipeline HSET/ZADD/GEOADD" --> Redis
    Worker -- "1 UNNEST Batch Upsert" --> PG

    Admin["Admin Browser"] -- "HTTPS + HTTP/2 Range 206" --> Static
    Admin -- "HTTPS API" --> Query
    Query -- "Hot state (<1ms)" --> Redis
    Query -- "Track history" --> CH
    Query -- "L1 -> L2a -> L2b Cache" --> PG
    Query -. "L3 Lazy On-Demand khi Miss" .-> Nom
```

---

## 3. Phân tích lựa chọn công nghệ (Architecture Decision Records)

### ADR-01: Backend Rust 1 Binary đa chế độ (`all | ingest | worker`)
- **Lý do chọn Rust (`axum`, `tokio`, `rustls`, `rdkafka`, `sqlx`)**:
  - Không có Garbage Collector → độ trễ p99 ổn định ở tải cao, tiêu thụ RAM cực thấp (binary release chạy thực tế chỉ tốn vài chục MB RAM).
  - Một mã nguồn duy nhất ([main.rs](file:///home/vbox/projects/location/server/src/main.rs)) hỗ trợ 3 chế độ qua biến `RUN_MODE`:
    - `all`: Chạy gộp Ingest API + Admin UI + Kafka Batch Flusher (phù hợp môi trường dev hoặc single-node <100k user).
    - `ingest`: Chỉ mở HTTPS API & Admin UI (scale ngang sau Load Balancer L4/L7).
    - `worker`: Chỉ chạy Kafka Consumer Group (scale ngang tương ứng số lượng partition của Kafka).

### ADR-02: Apache Kafka (KRaft mode) làm bộ đệm Write Path
- **Tại sao dùng Kafka KRaft**:
  - Mã nguồn mở hoàn toàn **Apache 2.0**, loại bỏ ZooKeeper từ bản 3.x (nhẹ và đơn giản hơn nhiều so với kiến trúc cũ).
  - Tách rời tốc độ nhận request (`202 Accepted` trong vài ms) khỏi tốc độ ghi DB (backpressure chuẩn: nếu Kafka gặp sự cố, API trả `503 Service Unavailable` kèm `Retry-After: 5` để Mobile App giữ nguyên trong SQLite Offline Queue).
  - **Partitioning theo `device_id`**: Đảm bảo toàn bộ điểm của cùng một thiết bị giữ đúng thứ tự thời gian và cho phép nhiều Worker tiêu thụ song song.
  - **At-least-once / Zero data loss**: Worker tắt `enable.auto.commit = false` và **chỉ commit offset sau khi ClickHouse xác nhận ghi batch thành công** ([consumer.rs](file:///home/vbox/projects/location/server/src/kafka/consumer.rs)).

### ADR-03: ClickHouse cho bảng lịch sử `locations` (thay vì TimescaleDB/Postgres thuần)
- **So sánh quyết định**:
  - **PostgreSQL + TimescaleDB**: Phù hợp gọn nhẹ ở mốc 30–90 ngày & ≤400k user, nhưng khó scale ngang khi vượt 1 triệu user hoặc lưu trữ nhiều năm.
  - **ClickHouse**: Chuyên trị append-only hàng trăm tỷ dòng — đạt **500k–1M+ rows/sec/node**, nén columnar chuyên dụng (`Delta + ZSTD` cho timestamp, `Gorilla + ZSTD` cho `lat/lng`, `FixedString(8)` cho `geohash`) còn **~8–12 bytes/row**, hỗ trợ sẵn **Sharding/Replication** và **S3 Tiered Storage miễn phí** cho bài toán lưu nhiều năm.
- **Khả năng thay thế**: Tầng lưu trữ lịch sử được trừu tượng hóa qua trait `LocationRepository` ([storage/mod.rs](file:///home/vbox/projects/location/server/src/storage/mod.rs)), cho phép đổi backend mà không ảnh hưởng API, Kafka Worker hay UI.

### ADR-04: PostgreSQL + PostGIS cho Metadata & Spatial Geocode Cache
- ClickHouse không phù hợp cho OLTP (`UPDATE` lẻ, auth, spatial radius `ST_DWithin`).
- **PostgreSQL + PostGIS** đảm nhận 2 bảng nhỏ nhưng yêu cầu chỉ mục chính xác:
  - `devices` (~1 triệu dòng — rất nhẹ với Postgres).
  - `geocode_cache` (vài triệu ô Geohash-8 duy nhất kèm **GiST Spatial Index** cho truy vấn bán kính 20m trong ~1–2ms).

### ADR-05: Redis làm State nóng & L1 Cache
- **Tránh 1 triệu `UPDATE`/phút xuống Postgres**: Vị trí mới nhất + pin + tốc độ của 1 triệu thiết bị chiếm chỉ **~400–600 MB RAM** trên Redis, phục vụ sidebar Admin trong `<1ms`.
- Chính sách `maxmemory-policy allkeys-lru`: Tự đẩy các ô địa chỉ hẻo lánh ít người xem khỏi RAM khi đầy, giữ các khu vực đông đúc luôn nằm trên RAM (dữ liệu gốc vẫn an toàn trên PostgreSQL L2).

### ADR-06: 100% Self-Hosted Bản đồ (PMTiles + MapLibre/Leaflet 2D) & Geocoding (Nominatim)
- **Rủi ro khi dùng Google Maps API ở quy mô lớn**:
  - Chi phí cao (~$5/1.000 req Geocoding, ~$7/1.000 lượt load Map JS).
  - **Google Maps Platform ToS §3.2.3(b)** nghiêm cấm lưu trữ lâu dài `formatted_address` vào DB để tối ưu chi phí (chỉ miễn trừ `place_id` và `lat/lng` forward-geocode tối đa 30 ngày).
- **Giải pháp Self-hosted đã triển khai**:
  - **Nền bản đồ**: 1 file duy nhất `vietnam.pmtiles` (~896 MB, trích xuất từ Protomaps/OSM zoom 0–15) serve trực tiếp từ Rust server qua HTTP/2 `206 Partial Content` (tách khỏi `CompressionLayer` để không làm hỏng byte-range request). Tốn **0 MB RAM render, 0% CPU render**.
  - **Frontend thích ứng phần cứng**: Dùng **MapLibre GL JS (WebGL 60fps)** trên máy có GPU và **tự động fallback sang Leaflet + `protomaps-leaflet` (2D HTML5 Canvas đọc cùng file `vietnam.pmtiles`)** trên máy ảo/trình duyệt tắt WebGL. Toàn bộ JS/CSS, font tiếng Việt Noto Sans PBF và sprites được đóng gói nội bộ → **0 gọi CDN ngoài**.
  - **Reverse Geocoding**: Container **Self-hosted Nominatim 5.3** nạp dữ liệu OpenStreetMap Việt Nam (`IMPORT_STYLE=address`, mount file `.osm.pbf` offline) → chi phí **`$0` mãi mãi**, toàn quyền lưu vĩnh viễn vào Postgres/Redis hợp pháp theo giấy phép **ODbL** *(chỉ cần hiển thị dòng `© OpenStreetMap contributors`)*.

---

## 4. Thiết kế Luồng dữ liệu (Data Flows)

### 4.1. Write Path — Tiếp nhận & Ghi theo lô (Ingestion Pipeline)

```mermaid
sequenceDiagram
    participant Phone as Mobile App (Flutter)
    participant API as Rust Ingest API
    participant Kafka as Apache Kafka (locations.raw)
    participant Worker as Rust Batch Flusher
    participant CH as ClickHouse
    participant Redis as Redis
    participant PG as PostgreSQL

    Phone->>API: POST /api/v1/locations/batch (HTTPS, Gzip, Bearer Token)
    API->>API: Xác thực Token, validate lat/lng, tính Geohash-8 (~µs)
    API->>Kafka: Produce Async (key = device_id, LZ4)
    API-->>Phone: 202 Accepted (latency < 10ms)
    Note over API: 0 lần gọi Geocoding API trên Write Path

    loop Gom đủ 5.000 điểm HOẶC hết 1.000ms
        Kafka-->>Worker: Consume messages (auto-commit = false)
    end

    Worker->>CH: 1 HTTP POST INSERT FORMAT JSONEachRow (Bulk)
    par Cập nhật song song sau khi ClickHouse OK
        Worker->>Redis: 1 Pipeline (gộp trùng device_id -> HSET + ZADD + GEOADD)
    and
        Worker->>PG: 1 SQL UNNEST Batch Upsert bảng devices
    end
    Worker->>Kafka: Commit Offsets (Manual Async)
```

- **Chống Thundering Herd phía client**: App di động tự cộng **Random Jitter ±5%** vào chu kỳ `interval` để dàn đều lưu lượng thay vì bắn tập trung vào giây `:00`.
- **Graceful Shutdown**: Khi nhận `SIGTERM` / `SIGINT`, Worker tự động flush nốt toàn bộ buffer đang nằm trong RAM xuống ClickHouse trước khi tắt tiến trình.

### 4.2. Read Path & Kiến trúc Cache 2 luồng

#### Luồng A: Hot Device State Cache (Redis)
| Key Pattern | Kiểu dữ liệu | TTL | Mục đích |
| :--- | :--- | :---: | :--- |
| `device:state:{device_id}` | Hash (`lat`, `lng`, `geohash`, `speed`, `battery`, `accuracy`, `recorded_at`, `name`) | 7 ngày | Làm giàu dữ liệu trực tiếp cho danh sách thiết bị trên Admin UI bằng **1 Redis Pipeline** |
| `devices:last_seen` | Sorted Set (score = Unix timestamp) | — | Phân trang thiết bị hoạt động gần nhất (`ZREVRANGE`) không cần quét 1 triệu key |
| `devices:geo` | Geo Set | — | Chỉ mục không gian nóng trên RAM (sẵn sàng mở rộng tìm thiết bị theo bán kính) |

#### Luồng B: Cache Địa chỉ Đa tầng — Lazy On-Demand (`L1 → L2a → L2b → L3`)

```mermaid
flowchart TD
    In["Admin xem lộ trình / click điểm (lat, lng)\n-> Tính Geohash-8 (~38m x 19m)"] --> L1{"L1: Redis RAM\n1 lệnh MGET geo:addr:<gh> (~0.3ms)"}
    L1 -- "HIT" --> Done["Trả địa chỉ ngay ($0)"]
    L1 -- "MISS" --> L2A{"L2a: PostgreSQL PK\nWHERE geohash = ANY($1) (~1-2ms)"}
    L2A -- "HIT" --> Warm1["Warm lại Redis L1 -> Trả địa chỉ ($0)"]
    L2A -- "MISS (có thể lệch biên ô)" --> L2B{"L2b: PostGIS Spatial\nST_DWithin(geom, pt, 20m) (~2-3ms)"}
    L2B -- "HIT" --> Warm2["Gắn alias ô mới vào Redis L1\n-> Lần sau trúng thẳng L1! ($0)"]
    L2B -- "MISS hoàn toàn" --> Lock{"Singleflight Lock\nRedis SETNX geo:lock:<gh> EX 10"}
    Lock -- "Request khác đang gọi" --> Wait["Chờ 180ms rồi đọc lại L1"]
    Lock -- "Giành được lock" --> Quota{"Kiểm tra trần ngày\nINCR geo:quota:YYYY-MM-DD <= LIMIT"}
    Quota -- "Vượt trần" --> Cap["Trả quota_exceeded = true"]
    Quota -- "Hợp lệ" --> L3["Rate Limit -> Gọi L3 Provider\n(Self-hosted Nominatim / Google)"]
    L3 --> Persist["Lưu L2 Postgres/PostGIS\n(kèm Negative Cache 24h nếu rỗng)\n+ Warm L1 Redis + Xóa lock"] --> Done
```

**5 cơ chế bảo vệ cốt lõi**:
1. **Batch Lookup (`MGET` + `ANY($1)`)**: Lộ trình 1.440 điểm/ngày được gom trùng trước theo `geohash_8` rồi tra hàng loạt trong 1 round-trip (~3–5ms).
2. **L2b PostGIS `ST_DWithin(20m)` + Alias L1**: Khắc phục nhược điểm lệch biên ô Geohash — khi 2 điểm cách nhau vài mét rơi sang 2 ô sát vách, PostGIS cứu ở lần đầu duy nhất rồi gắn alias lên Redis L1 để mọi lần sau ăn thẳng RAM (`0.3ms`).
3. **Singleflight Lock (`SETNX`)**: Chống Cache Stampede khi nhiều Admin cùng mở xem 1 khu vực mới đồng thời.
4. **Negative Caching (24h)**: Các tọa độ ngoài biển/vùng trống trả về `is_empty = true` vẫn được cache 24h để tránh gọi lặp vô ích.
5. **Lazy On-Demand thông minh**: Đường dẫn Ingest **0 lần gọi Geocoder**; khi mở lịch sử, bản đồ vẽ ngay Polyline trước, chỉ tự resolve điểm đầu, điểm cuối và các **điểm dừng (Stay-points)**, hoặc resolve theo điểm Admin bấm click / nút *"Tra địa chỉ lộ trình"*.

---

## 5. Thiết kế Cơ sở dữ liệu & Chiến lược Lưu trữ đa mốc thời gian

### 5.1. ClickHouse — Bảng lịch sử `location_tracker.locations`
Xem [001_init.sql (ClickHouse)](file:///home/vbox/projects/location/server/migrations/clickhouse/001_init.sql):
- **Engine**: `MergeTree`
- **Partitioning**: `PARTITION BY toYYYYMM(recorded_at)`
- **Sorting Key**: `ORDER BY (device_id, recorded_at)` → truy vấn lịch sử của 1 thiết bị theo khoảng thời gian đọc tuần tự đúng 1 đoạn nhỏ trên đĩa (~10–30ms).
- **Compression Codecs**:
  - `recorded_at`, `received_at`: `DateTime64(3, 'UTC') CODEC(Delta, ZSTD(1))`
  - `latitude`, `longitude`: `Float64 CODEC(Gorilla, ZSTD(1))`
  - `geohash`: `FixedString(8) CODEC(ZSTD(1))` *(lưu 8 byte thay vì lặp lại chuỗi địa chỉ 150 byte)*

#### Lộ trình mở rộng Retention (30 ngày → nhiều năm)
| Mốc lưu trữ | Quy mô @ 1M user (1p/lần) | Kiến trúc triển khai trên ClickHouse |
| :--- | :---: | :--- |
| **30 – 90 ngày** | ~0,4 – 1,3 TB sau nén | 1–2 node NVMe với `TTL toDateTime(recorded_at) + INTERVAL 90 DAY DELETE` *(đang cấu hình mặc định)* |
| **6 tháng – 1 năm** | ~2,6 – 5,2 TB sau nén | Bật **ClickHouse Tiered Storage**: `0–30 ngày` nằm trên SSD NVMe; `31–365 ngày` tự đẩy part sang **S3 / MinIO / Cloudflare R2** (`TO VOLUME 's3_cold'`), câu SQL query không đổi |
| **Nhiều năm (2–5+ năm)** | >10 TB sau nén | **Hot–Warm–Cold**: Dữ liệu >1 năm export sang **Apache Parquet** trên S3 (tùy chọn áp dụng nén Douglas-Peucker / gộp điểm đứng yên giảm thêm 60–80% dung lượng), truy vấn lại bằng hàm `s3()` khi cần |

### 5.2. PostgreSQL + PostGIS — Metadata & Cache địa chỉ
Xem [001_init.sql (PostgreSQL)](file:///home/vbox/projects/location/server/migrations/postgres/001_init.sql):
- **`devices`**: `id (PK)`, `name`, `created_at`, `last_seen_at` *(index DESC)*, `last_latitude`, `last_longitude`, `last_geohash`.
- **`geocode_cache`**: `geohash (PK)`, `latitude`, `longitude`, `geom GEOMETRY(Point, 4326)` *(GiST index)*, `formatted_address`, `street`, `ward`, `district`, `city`, `country`, `place_id`, `provider`, `is_empty`, `updated_at`, `expires_at` *(NULL = vĩnh viễn theo ODbL khi dùng OSM)*.

---

## 6. Giao diện API & Kiến trúc Bảo mật

### 6.1. Bảo mật truyền tải & Mạng
- **HTTPS-Only tuyệt đối**: Rust server dùng `axum-server` + `rustls` (TLS 1.2/1.3), không mở cổng HTTP cleartext. Mobile App chặn hoàn toàn `http://` ở cả tầng ứng dụng, Android (`usesCleartextTraffic="false"` + `network_security_config.xml`) và iOS (strict ATS `NSAllowsArbitraryLoads=false`).
- **Private Root CA + IP-SAN Certificate**: Script [gen_certs.sh](file:///home/vbox/projects/location/server/scripts/gen_certs.sh) sinh Root CA (`ca.pem`) và Server Cert (`server.pem`, hạn 397 ngày chuẩn iOS/Android) gắn `subjectAltName = IP:<SERVER_IP>`. App nạp `ca.pem` vào `SecurityContext` — **không bao giờ tắt kiểm tra chứng chỉ SSL**.
- **Cô lập cổng hạ tầng**: Trên server public, chỉ mở duy nhất cổng **`8443/tcp` (HTTPS)**; toàn bộ Kafka (`9092`), ClickHouse (`8123`, `19000`), PostgreSQL (`5432`), Redis (`6379`) và Nominatim (`8080`) chỉ bind trên `127.0.0.1`.

### 6.2. Xác thực & Phân quyền
- **Device Ingest API**: `Authorization: Bearer <DEVICE_API_TOKEN>` (so sánh constant-time chống timing attack).
- **Admin Web UI & API**: Đăng nhập bằng `ADMIN_USERNAME` / `ADMIN_PASSWORD`, cấp cookie phiên ký **HMAC-SHA256 stateless** (`HttpOnly; Secure; SameSite=Strict; Max-Age=86400`), giúp scale ngang nhiều node `ingest` mà không cần sticky session.

### 6.3. Danh mục Endpoints chính
| Method | Endpoint | Auth | Chức năng |
| :--- | :--- | :--- | :--- |
| `GET` | `/api/v1/health` | Public | Kiểm tra sức khỏe 4 thành phần (`kafka`, `clickhouse`, `postgres_postgis`, `redis`) |
| `POST` | `/api/v1/locations` | Device Bearer | Nhận 1 điểm GPS → Kafka (`202 Accepted`) |
| `POST` | `/api/v1/locations/batch` | Device Bearer | Nhận tối đa 500 điểm/batch (hỗ trợ `Content-Encoding: gzip`, giới hạn 2 MB) → Kafka |
| `POST` | `/api/v1/admin/login` | Public | Xác thực Admin và cấp session cookie |
| `GET` | `/api/v1/admin/config` | Public/Admin | Trạng thái auth, `pmtiles_available`, provider & quota geocode |
| `GET` | `/api/v1/devices` | Admin Cookie | Danh sách thiết bị kèm trạng thái nóng từ Redis |
| `GET` | `/api/v1/locations` | Admin Cookie | Lịch sử điểm từ ClickHouse + ghép sẵn địa chỉ cache + Stay-points |
| `POST` | `/api/v1/geocode/resolve` | Admin Cookie | Lazy On-Demand Reverse Geocode (L1 → L2a → L2b → L3) |
| `GET` | `/tiles/vietnam.pmtiles` | Public | Phục vụ bản đồ vector tự lưu trữ (HTTP/2 `206 Partial Content`, không gzip) |

---

## 7. Kết quả kiểm chứng thực tế trên Server `DEMO`

Hệ thống đã được triển khai thực tế trên server public `DEMO` (`79.137.64.34`) và đo đạc trên **2.584 điểm GPS thực tế** thu thập từ thiết bị Android (`SM_S711B`). Chi tiết xem thêm tại [analytics_report.md](file:///home/vbox/projects/location/analytics_report.md).

### 7.1. Hiệu quả Cache địa chỉ đa tầng
| Chỉ số đo thực tế | Kết quả | Nhận xét |
| :--- | :---: | :--- |
| Tổng điểm GPS đã thu thập (ClickHouse) | **2.584 điểm** | Gồm 2 cụm đứng yên lớn & các đoạn di chuyển |
| Số ô Geohash-8 duy nhất | **47 ô** | Riêng gom theo Geohash-8 giảm **98,18%** trùng lặp |
| Số lần thực sự gọi API L3 (Postgres `geocode_cache`) | **4 lần** | Chiếm **0,15%** tổng số điểm |
| Số ô phủ trong Redis L1 (`geo:addr:*`) | **13 ô** | **4 ô gốc + 9 ô hàng xóm** do PostGIS L2b cứu & gắn alias |
| Độ phủ trực tiếp trên Redis L1 | **98,07%** (`2.534/2.584`) | Nhờ PostGIS L2b + Alias, độ phủ tăng từ 34,4% lên **98,07%** |
| Tỉ lệ tiết kiệm so với gọi API trực tiếp | **99,85%** | Quy đổi Google API: `$12.92` → **`$0.02`** (và **`$0.00`** với Self-hosted Nominatim) |

### 7.2. Độ lệch GPS đứng yên & Dung lượng Self-hosted thực tế
- **Độ lệch GPS đứng yên (`speed ≤ 0.5 m/s`)**:
  - Trong nhà / tòa nhà cao tầng (`w7epx4`, 1.909 điểm): lệch TB **7,11m**, **p95 = 15,31m**, p99 = 27,58m, spike max = 134,41m.
  - Không gian thoáng hơn (`w7eprk`, 618 điểm): lệch TB **1,85m**, **p95 = 3,52m**.
  - → Ngưỡng mặc định `GEOCODE_RADIUS_METERS=20` khớp sát **p95** thực tế (có thể nâng lên `30m` để phủ luôn p99 trong tòa nhà).
- **Tài nguyên Self-hosted trên `DEMO`**:
  - `vietnam.pmtiles`: **896 MB** (trích xuất trong ~30s), trả `HTTP/2 206` trực tiếp từ Rust.
  - `lt_nominatim` (toàn bộ đường phố & địa chỉ Việt Nam): **9,70 GB** volume sau khi đánh index, trả kết quả nội bộ trên `127.0.0.1:8080` trong vài mili-giây (`$0`).

---

## 8. Infrastructure Sizing & Ước tính Tài nguyên Hạ tầng

### 8.1. Công thức tính nhanh Sizing (tham số hóa theo `N` thiết bị, chu kỳ `T` giây, lưu `D` ngày)

- **Tải ghi trung bình (points/sec)**: `RPS_avg = N / T`
- **Tải ghi đỉnh (Peak — reconnect / đầu phút)**: `RPS_peak ≈ 3.5 × RPS_avg` *(đã có Jitter ±5% phía mobile)*
- **Băng thông Ingress HTTPS** *(~600 bytes/ping gồm HTTP/2 headers + Gzip JSON + TLS overhead)*:
  - `BW_avg (MB/s) ≈ RPS_avg × 600 / 10^6`
  - `Traffic / tháng (TB) ≈ BW_avg × 2.592`
- **Ổ đĩa ClickHouse (Hot NVMe, 12 bytes/row đã nén + 50% headroom merge)**:
  - `Disk_CH_per_replica (GB) ≈ (N × (86400 / T) × D × 12 × 1.5) / 10^9`
- **Ổ đĩa Kafka (giữ log 72h, ~100 bytes/msg nén LZ4 + 50% headroom)**:
  - `Disk_Kafka_total (GB) ≈ (N × (86400 / T) × 3 × 100 × RF × 1.5) / 10^9`
- **RAM Redis (Hot State ~600B/thiết bị + L1 Geocode Cache ~1–4 GB)**:
  - `RAM_Redis (GB) ≈ (N × 600 / 10^9) + 2..4 GB`

---

### 8.2. Bảng Sizing chi tiết từng thành phần (Kịch bản tải nặng: 1 phút/lần, lưu 90 ngày)

#### Mốc 1 — Quy mô vừa: **50.000 user** *(~833 điểm/giây TB · ~3.000 peak · ~78 GB ClickHouse/90 ngày)*
Chạy gọn trên **1 máy chủ duy nhất** (`RUN_MODE=all`, tương tự server `DEMO` hiện tại):

| Thành phần | Số Node | vCPU | RAM | Ổ đĩa (SSD/NVMe) | Ghi chú |
| :--- | :---: | :---: | :---: | :---: | :--- |
| **Toàn bộ 6 container** (`lt_server` + `kafka` + `clickhouse` + `postgres` + `redis` + `nominatim`) | **1 node** | **8 vCPU** | **16–32 GB** | **250–300 GB NVMe** | Đủ chạy 50k user @ 1 phút/lần (hoặc tới **200k user @ 5 phút/lần**) |

---

#### Mốc 2 — Quy mô lớn (HA): **400.000 user** *(~6.670 điểm/giây TB · ~25.000 peak · ~622 GB ClickHouse/90 ngày)*

| Thành phần | Số Node / Topology | Cấu hình mỗi Node | Tổng vCPU / RAM / Disk | Ghi chú vận hành |
| :--- | :--- | :--- | :--- | :--- |
| **Load Balancer (L4/L7)** | 2 (Active/Passive) | 2 vCPU · 4 GB · 20 GB | 4 vCPU · 8 GB | HAProxy / Nginx / Cloud NLB (passthrough TLS hoặc terminate TLS) |
| **Rust Ingest (`RUN_MODE=ingest`)** | 2 (Active/Active) | 4 vCPU · 4 GB · 20 GB | 8 vCPU · 8 GB | Gánh ~12.5k peak req/s mỗi node; mount `vietnam.pmtiles` (896 MB) |
| **Rust Worker (`RUN_MODE=worker`)** | 2 (Consumer Group) | 2 vCPU · 2 GB · 20 GB | 4 vCPU · 4 GB | Tiêu thụ 12 partitions Kafka (6 partition/worker), batch 5k/1s |
| **Apache Kafka (KRaft)** | 3 brokers (`RF=2` hoặc `3`) | 4 vCPU · 8 GB · 400 GB NVMe | 12 vCPU · 24 GB · 1.2 TB | 12 partitions `locations.raw`, giữ log 72h, nén LZ4 |
| **ClickHouse** | 2 (1 Shard × 2 Replicas HA) | 8 vCPU · 32 GB · 1.5 TB NVMe | 16 vCPU · 64 GB · 3 TB | ~622 GB dữ liệu/90 ngày + headroom merge/backup |
| **PostgreSQL + PostGIS** | 2 (Primary + Standby) | 4 vCPU · 8–16 GB · 100 GB NVMe | 8 vCPU · 16–32 GB · 200 GB | 400k `devices` (~100 MB) + `geocode_cache` (~1–2 GB) |
| **Redis (Sentinel HA)** | 3 (1 Master + 2 Replicas) | 2 vCPU · 4 GB · 20 GB | 6 vCPU · 12 GB | ~250 MB hot state + 2–3 GB L1 Geocode Cache (`allkeys-lru`) |
| **Self-hosted Nominatim (VN)** | 1–2 | 4 vCPU · 8 GB · 30 GB NVMe | 4–8 vCPU · 8–16 GB · 30–60 GB | 9,7 GB DB VN; 99,85% request đã chặn ở Redis/PostGIS |
| **TỔNG CỤM 400k USER (HA)** | **16–17 VM/Pod** *(có thể ghép node)* | — | **~62 vCPU · ~144 GB RAM · ~4.5 TB NVMe** | Nếu chu kỳ là **5 phút/lần**, giảm gần **60%** tài nguyên cụm trên! |

---

#### Mốc 3 — Quy mô rất lớn (Full HA + Sharded): **>1.000.000 user** *(~16.700 điểm/giây TB · ~60.000 peak · ~1,55 TB ClickHouse/90 ngày)*

| Thành phần | Số Node / Topology | Cấu hình mỗi Node | Tổng vCPU / RAM / Disk | Ghi chú vận hành |
| :--- | :--- | :--- | :--- | :--- |
| **Load Balancer (L4/L7)** | 2 (Active/Passive) | 4 vCPU · 8 GB · 20 GB | 8 vCPU · 16 GB | Băng thông tối thiểu 1 Gbps (peak ~300 Mbps) |
| **Rust Ingest (`RUN_MODE=ingest`)** | 4 (Active/Active) | 8 vCPU · 8 GB · 20 GB | 32 vCPU · 32 GB | Dư tải 60k–80k peak HTTPS req/s (N+1 redundancy) |
| **Rust Worker (`RUN_MODE=worker`)** | 4 (Consumer Group) | 4 vCPU · 4 GB · 20 GB | 16 vCPU · 16 GB | Tiêu thụ 24–32 partitions Kafka, bulk insert song song |
| **Apache Kafka (KRaft)** | 3 brokers (`RF=3`) | 8 vCPU · 16 GB · 1 TB NVMe | 24 vCPU · 48 GB · 3 TB | 24–32 partitions, chịu mất 1 broker không gián đoạn |
| **ClickHouse (Sharded HA)** | 4 (2 Shards × 2 Replicas) | 16 vCPU · 64 GB · 2 TB NVMe | 64 vCPU · 256 GB · 8 TB | Mỗi shard giữ ~780 GB/90 ngày; gắn thêm **S3/R2** cho lưu 1 năm+ |
| **PostgreSQL + PostGIS** | 2 (Primary + Standby) | 8 vCPU · 16–32 GB · 200 GB NVMe | 16 vCPU · 32–64 GB · 400 GB | 1M `devices` (~250 MB) + vài triệu ô `geocode_cache` (~2–4 GB) |
| **Redis (Sentinel HA)** | 3 (1 Master + 2 Replicas) | 4 vCPU · 8 GB · 40 GB | 12 vCPU · 24 GB | ~600 MB hot state + 4–6 GB L1 Geocode Cache |
| **Self-hosted Nominatim (VN)** | 2 (sau internal LB) | 4 vCPU · 8 GB · 30 GB NVMe | 8 vCPU · 16 GB · 60 GB | Chịu tải 100–400 req/s khi cache miss |
| **Object Storage (S3 / R2 / MinIO)** | Managed / Cluster | — | **~6 TB** *(nếu lưu 1 năm)* | Chứa ClickHouse Cold Tier (ngày 31–365) & Archive Parquet |
| **TỔNG CỤM >1M USER (Full HA)** | **24 VM/Pod** *(hoặc 6–8 máy Bare-metal)* | — | **~180 vCPU · ~440 GB RAM · ~11.5 TB NVMe** | Đạt SLA ≥ 99,95%, chịu lỗi mất bất kỳ 1 node đơn lẻ nào |

---

### 8.3. Ảnh hưởng của Chu kỳ gửi (Interval) & Thời gian lưu (Retention) tới ổ đĩa ClickHouse

*(Tính cho 1 bản sao — nhân 2 nếu chạy HA `RF=2`)*:

| Quy mô & Chu kỳ | Lưu 30 ngày | Lưu 90 ngày | Lưu 1 năm (30d NVMe + 335d S3) | Lưu 3 năm (Parquet S3) |
| :--- | ---: | ---: | ---: | ---: |
| **400k user · 5 phút/lần** | ~42 GB | ~125 GB | 42 GB NVMe + ~460 GB S3 | ~1,4 TB S3 |
| **400k user · 1 phút/lần** | ~207 GB | ~622 GB | 207 GB NVMe + ~2,3 TB S3 | ~7,0 TB S3 |
| **1M user · 5 phút/lần** | ~104 GB | ~311 GB | 104 GB NVMe + ~1,15 TB S3 | ~3,5 TB S3 |
| **1M user · 1 phút/lần** | ~518 GB | ~1,55 TB | 518 GB NVMe + **~5,8 TB S3** | **~17,5 TB S3** |

> **Lưu ý tiết kiệm lớn**: Nếu bật **Adaptive Stationary Heartbeat** trên app (đứng yên gửi 5–10 phút/lần, di chuyển mới gửi 1 phút/lần), thực tế 1 người dùng trung bình đứng yên ~80% thời gian trong ngày → **tổng dung lượng & tải thực tế giảm ~65–75%** (tương đương gần sát hàng **5 phút/lần** dù lộ trình di chuyển vẫn chi tiết 1 phút/lần!).

---

### 8.4. Băng thông mạng & Kết nối đồng thời

| Quy mô (@ 1 phút/lần) | Băng thông Ingress TB | Băng thông Peak | Tổng lưu lượng / tháng | Kết nối TCP đồng thời (HTTP/2 Keep-Alive) |
| :--- | ---: | ---: | ---: | ---: |
| **50k user** | ~4 Mbps | ~15 Mbps | ~1,3 TB/tháng | ~2.000 – 5.000 |
| **400k user** | ~32 Mbps | ~120 Mbps | ~10,4 TB/tháng | ~15.000 – 40.000 |
| **1.000.000 user** | ~80 Mbps | ~300 Mbps | ~26 TB/tháng | ~40.000 – 100.000 *(chỉnh `ulimit -n 262144` & `somaxconn=65535`)* |

---

### 8.5. Ước tính Chi phí Hạ tầng Tham khảo / Tháng (Lưu 90 ngày @ 1 phút/lần)

| Mốc quy mô | Thuê Bare-metal / VPS hiệu năng cao *(Hetzner / OVH / DC Việt Nam)* | Cloud Managed *(AWS / GCP)* | So sánh nếu dùng Google Maps Geocoding API (không tối ưu) |
| :--- | :---: | :---: | :---: |
| **50k user** *(1 node)* | **~$35 – $65 / tháng** | ~$150 – $250 / tháng | ~$10.000+ / tháng |
| **400k user** *(HA)* | **~$280 – $480 / tháng** | ~$1.200 – $2.200 / tháng | ~$80.000+ / tháng |
| **1.000.000 user** *(Full HA + S3 1 năm)* | **~$750 – $1.300 / tháng** | ~$3.500 – $6.000 / tháng | ~$200.000+ / tháng |

---

## 9. Triển khai, Scaling & Hạng mục tối ưu tiếp theo

### 9.1. Lộ trình Scale ngang lên >1 triệu User
1. **Giai đoạn 1 (< 50k user — Hiện tại)**: 1 node Docker Compose (`RUN_MODE=all`) chạy trọn gói 6 container (`lt_server`, `lt_kafka`, `lt_clickhouse`, `lt_postgres`, `lt_redis`, `lt_nominatim`).
2. **Giai đoạn 2 (50k – 400k user)**:
   - Tách `lt_server` thành cụm **2–4 node `RUN_MODE=ingest`** sau Load Balancer (Nginx/HAProxy/NLB) + **2–6 node `RUN_MODE=worker`** tiêu thụ chung Consumer Group trên Kafka (tăng số partition `locations.raw` lên 12–24).
   - Đặt ClickHouse trên máy chủ SSD NVMe riêng; bật Redis replication/Sentinel.
3. **Giai đoạn 3 (> 1 triệu user)**:
   - Cụm **Kafka 3 broker** (`replication-factor=3`, 24–48 partitions).
   - Cụm **ClickHouse Sharded + Replicated** kèm **S3 Tiered Storage** cho dữ liệu >30 ngày.
   - Chạy nhiều replica **Self-hosted Nominatim** (hoặc **Photon**) sau internal LB nếu lưu lượng tra địa chỉ lớn.

### 9.2. Các điểm tối ưu đã xác định cho phiên bản kế tiếp
1. **Gộp cụm đứng yên khi vẽ Polyline (Stay-point Collapsing)**: Hiện bản đồ đang nối thẳng tọa độ thô nên khi ngồi yên trong tòa nhà (`accuracy ~30m`, `speed = 0`) xuất hiện đường ziczac ngắn & cộng quãng đường ảo → gom về tâm điểm dừng `P1` kèm vòng tròn `accuracy` khi hiển thị.
2. **Lọc GPS Spike & Adaptive Stationary Heartbeat**: Gắn cờ/lọc các điểm nhiễu `accuracy > 50m` khi vẽ lộ trình; kết hợp phát hiện đứng yên trên Mobile App để giảm 60–80% lưu lượng ghi ClickHouse và tiết kiệm pin khi scale >1 triệu thiết bị.
3. **Observability**: Bổ sung Prometheus metrics (`/metrics`) cho tốc độ ingest, Kafka consumer lag, độ trễ ClickHouse flush và tỉ lệ Hit/Miss theo từng tầng Cache (L1/L2a/L2b/L3).
