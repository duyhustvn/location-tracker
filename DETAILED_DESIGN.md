# Thiết kế Chi tiết Hệ thống — Location Tracker (LLD)

- **Phiên bản**: `v3.1` *(MongoDB 7 mặc định · Không gắn tên file/hàm mã nguồn)*
- **Ngày cập nhật**: `2026-12-22`
- **Tài liệu tổng quan**: Xem [ARCHITECTURE.md](./ARCHITECTURE.md) để nắm bối cảnh bài toán, ADRs, số liệu `DEMO` và Sizing.

---

## 1. Phân rã Thành phần Logic

Hệ thống backend được chia thành 6 nhóm thành phần độc lập, giao tiếp qua lớp trừu tượng kho dữ liệu để không phụ thuộc cứng vào một engine database cụ thể:

| Thành phần | Trách nhiệm chính |
| :--- | :--- |
| **Cấu hình & Khởi động** | Đọc biến môi trường, chọn chế độ chạy (`all`, `ingest`, `worker`), chọn backend Metadata DB (`mongodb` / `postgres`), chọn nhà cung cấp Geocoder (`nominatim` / `google`), hoặc chạy công cụ migrate dữ liệu 2 chiều rồi thoát. |
| **Xác thực & Phiên** | Xác thực Bearer Token cho thiết bị di động (so sánh constant-time); phát hành và kiểm tra cookie phiên Admin ký HMAC-SHA256 không trạng thái. |
| **API & Phục vụ tĩnh** | Tiếp nhận tọa độ GPS, phục vụ API quản trị, phục vụ giao diện Web tĩnh và phát bản đồ vector PMTiles hỗ trợ HTTP Range `206`. |
| **Hàng đợi & Gom lô (Kafka)** | Đẩy sự kiện GPS bất đồng bộ vào Kafka theo khóa `device_id`; worker tiêu thụ, gom batch và ghi xuống tầng lưu trữ. |
| **Dịch vụ Reverse Geocoding & Stay-points** | Quản lý cache địa chỉ đa tầng (`L1 → L2a → L2b → L3`), singleflight lock, giới hạn trần ngày, rate limit và phát hiện điểm dừng khi đọc lịch sử. |
| **Kho lưu trữ phân tầng** | Lớp trừu tượng cho kho lịch sử tọa độ (ClickHouse), kho metadata & cache địa chỉ không gian (**MongoDB 7 mặc định**, hỗ trợ dự phòng **PostgreSQL + PostGIS**) và bộ nhớ nóng (Redis). |

---

## 2. Mô hình Tiến trình & Pipeline Middleware

### 2.1. Chế độ vận hành (`RUN_MODE`)
- **`all`** *(mặc định)*: Chạy gộp máy chủ HTTPS API/UI và worker tiêu thụ Kafka trong cùng một tiến trình.
- **`ingest`**: Chỉ chạy máy chủ HTTPS (hiện đang phục vụ đồng thời cả API ghi từ thiết bị lẫn API đọc/tra cứu của Admin).
- **`worker`**: Chỉ chạy worker tiêu thụ Kafka Consumer Group để dễ scale ngang theo số partition.
- **Công cụ migrate CLI**: Hỗ trợ chuyển đổi toàn bộ dữ liệu `devices` và `geocode_cache` hai chiều giữa PostgreSQL và MongoDB (`--migrate pg-to-mongo` / `--migrate mongo-to-pg`).
- **Tắt tiến trình an toàn (Graceful Shutdown)**: Khi nhận tín hiệu dừng (`SIGINT`/`SIGTERM`), worker xả nốt toàn bộ dữ liệu đang đệm trong RAM xuống ClickHouse; máy chủ HTTPS chờ tối đa **10 giây** để hoàn tất các request đang xử lý.

### 2.2. Pipeline xử lý HTTP Request
- **Nhóm `/api/v1/*`**: Giới hạn body tối đa **2 MB**, tự động giải nén request Gzip từ mobile app, nén response trả về.
- **Nhóm `/tiles/*`**: Phục vụ file tĩnh **không qua lớp nén HTTP** để giữ nguyên cơ chế `206 Partial Content` (byte-range) cho bản đồ PMTiles; gắn header `Cache-Control: public, max-age=86400`.
- **Nhóm Web UI tĩnh (`/`)**: Phục vụ có nén response, fallback về trang chính khi truy cập thư mục.
- Toàn bộ request đi qua lớp ghi log HTTP tracing.

---

## 3. Thiết kế Chi tiết Luồng Ghi (Write Path)

```mermaid
sequenceDiagram
    participant Phone as Mobile App (Flutter)
    participant API as Ingest API (HTTPS)
    participant Kafka as Kafka (locations.raw)
    participant Worker as Batch Worker
    participant CH as ClickHouse
    participant Redis as Redis
    participant Mongo as MongoDB

    Phone->>API: POST /api/v1/locations/batch (HTTPS, Gzip, Bearer)
    API->>API: Kiểm tra Token + tọa độ hợp lệ + tính geohash-8
    API->>Kafka: Đẩy bất đồng bộ (key = device_id, LZ4, acks=1)
    alt Kafka sẵn sàng
        API-->>Phone: 202 Accepted {"status":"queued","accepted":N}
    else Kafka lỗi
        API-->>Phone: 503 + Retry-After: 5 (App giữ trong SQLite Queue)
    end

    loop Gom đủ BATCH_MAX_SIZE (5.000) HOẶC hết BATCH_FLUSH_INTERVAL_MS (1.000ms)
        Kafka-->>Worker: Nhận message (tắt auto-commit)
    end

    Worker->>CH: 1 HTTP POST INSERT FORMAT JSONEachRow
    alt ClickHouse lỗi
        Worker->>Worker: Giữ nguyên buffer, chờ 1s rồi retry (KHÔNG commit offset)
    else ClickHouse OK
        par Cập nhật song song (non-fatal)
            Worker->>Redis: 1 Pipeline (gộp trùng device_id -> HSET + EXPIRE + ZADD + GEOADD)
        and
            Worker->>Mongo: Upsert batch collection devices (gộp trùng theo device_id)
        end
        Worker->>Kafka: Commit offset bất đồng bộ
        Worker->>Worker: Xóa buffer
    end
```

### Cấu hình Kafka & Ngữ nghĩa tin cậy
- **Producer**: `compression.type=lz4`, `linger.ms=10`, `batch.size=65536`, `acks=1`, `message.timeout.ms=5000`, partition key = `device_id` để giữ đúng thứ tự thời gian của từng thiết bị.
- **Consumer**: `enable.auto.commit=false`, `auto.offset.reset=earliest`, `session.timeout.ms=15000`, `fetch.min.bytes=1`, `fetch.wait.max.ms=100`.
- **At-least-once**: Offset chỉ commit **sau khi** ClickHouse xác nhận ghi batch thành công. Lỗi ghi tạm thời ở Redis/MongoDB chỉ ghi log cảnh báo (non-fatal) để tránh làm kẹt consumer group; lần điểm tiếp theo sẽ tự đồng bộ lại trạng thái mới nhất.
- **Chống Thundering Herd**: Mobile App cộng ngẫu nhiên **±5% jitter** vào chu kỳ gửi.

---

## 4. Thiết kế Chi tiết Luồng Đọc, Cache Đa tầng & Điểm dừng

### 4.1. Hai chế độ tra cứu địa chỉ
1. **Đọc chỉ từ cache** *(dùng khi gọi `GET /api/v1/locations`)*: Chỉ đi qua `L1 → L2a → L2b`, **tuyệt đối không gọi nhà cung cấp L3**. Giới hạn tối đa **50 ô miss L2a** được kiểm tra bán kính L2b cho mỗi request nhằm giữ độ trễ đọc thấp.
2. **Phân giải theo nhu cầu (On-Demand)** *(dùng khi gọi `POST /api/v1/geocode/resolve`, tối đa **100 điểm/request**, khử trùng lặp theo `geohash-8`)*: Đi đầy đủ `L1 → L2a → L2b → Singleflight Lock → Quota ngày → Rate Limit → L3`.

```mermaid
flowchart TD
    In["Tọa độ (lat, lng) -> geohash-8 (~38m x 19m)"] --> L1{"L1: Redis MGET geo:addr:<gh>"}
    L1 -- "HIT" --> Done["Trả địa chỉ (cache_hit=true)"]
    L1 -- "MISS" --> L2A{"L2a: MongoDB find\n_id: {$in: miss_l1}\n& expires_at hợp lệ"}
    L2A -- "HIT" --> Warm1["SETEX Redis L1 -> Trả địa chỉ"]
    L2A -- "MISS" --> L2B{"L2b: MongoDB 2dsphere\n$nearSphere(location, maxDistance=20m)"}
    L2B -- "HIT" --> Warm2["SETEX Redis L1 (alias ô mới)\n-> Lần sau trúng thẳng L1"]
    L2B -- "MISS" --> Lock{"SET geo:lock:<gh> 1 NX EX 10"}
    Lock -- "Thua lock" --> Wait["Chờ 180ms -> đọc lại Redis L1"]
    Lock -- "Thắng lock" --> Quota{"INCR geo:quota:YYYY-MM-DD\n<= DAILY_GEOCODE_LIMIT"}
    Quota -- "Vượt trần" --> Cap["Giải phóng lock -> quota_exceeded=true"]
    Quota -- "Hợp lệ" --> RL["Giới hạn tốc độ (1000ms / RPS)"]
    RL --> L3["Gọi L3: Nominatim / Google"]
    L3 --> Save["Lưu MongoDB geocode_cache\n(Negative cache 24h nếu rỗng)\n+ SETEX Redis L1 + DEL lock"] --> Done
```

### 4.2. Thuật toán phát hiện điểm dừng (Stay-points)
- Thực thi ngay trên luồng đọc `GET /api/v1/locations` với ngưỡng mặc định: **bán kính `50,0 m`**, **thời lượng tối thiểu `120 giây`**.
- Quét tuần tự theo `recorded_at`: chọn một điểm neo, mở rộng các điểm kế tiếp khi khoảng cách Haversine đến điểm neo `<= 50 m`. Khi cụm có nhiều hơn 1 điểm và khoảng thời gian đầu–cuối `>= 120 s`, xuất một điểm dừng với tọa độ trung bình, `geohash-8`, thời điểm bắt đầu/kết thúc, tổng thời lượng và địa chỉ (nếu đã có cache).

---

## 5. Thiết kế Dữ liệu & Chỉ mục Chi tiết

### 5.1. ClickHouse — Bảng lịch sử `location_tracker.locations`

| Cột | Kiểu dữ liệu | Codec nén | Ghi chú |
| :--- | :--- | :--- | :--- |
| `device_id` | `LowCardinality(String)` | mặc định | Nén dictionary hiệu quả khi số thiết bị hữu hạn |
| `recorded_at` | `DateTime64(3, 'UTC')` | `Delta, ZSTD(1)` | Thời điểm thiết bị ghi nhận GPS |
| `received_at` | `DateTime64(3, 'UTC')` | `Delta, ZSTD(1)` | Thời điểm server tiếp nhận |
| `latitude` / `longitude` | `Float64` | `Gorilla, ZSTD(1)` | Tối ưu cho chuỗi số thực biến thiên nhỏ |
| `geohash` | `FixedString(8)` | `ZSTD(1)` | Khóa liên kết sang `geocode_cache` (không lưu text địa chỉ) |
| `accuracy`, `altitude`, `speed`, `heading` | `Float32` | `ZSTD(1)` | Thông số cảm biến |
| `battery_level` | `Int16` | `ZSTD(1)` | `-1` nếu thiết bị không báo pin |

- **Engine**: `MergeTree`
- **Phân vùng / Sắp xếp**: `PARTITION BY toYYYYMM(recorded_at)` · `ORDER BY (device_id, recorded_at)` · `SETTINGS index_granularity = 8192`
- **Retention mặc định**: `TTL toDateTime(recorded_at) + INTERVAL 90 DAY DELETE` *(có thể gắn S3/MinIO cold volume khi lưu ≥1 năm)*.

### 5.2. MongoDB 7 — Metadata & L2 Spatial Cache *(Mặc định)*
Database mặc định: `location_tracker`.

#### Collection `devices`
```json
{
  "_id": "android-59779e8b",
  "name": "SM_S711B",
  "created_at": ISODate("..."),
  "last_seen_at": ISODate("..."),
  "last_latitude": 21.016981,
  "last_longitude": 105.784186,
  "last_geohash": "w7epx4j8"
}
```
- **Index**: `idx_devices_last_seen` → `{ "last_seen_at": -1 }` (phục vụ phân trang danh sách thiết bị mới nhất).

#### Collection `geocode_cache`
```json
{
  "_id": "w7epx4j8",
  "latitude": 21.016981,
  "longitude": 105.784186,
  "location": { "type": "Point", "coordinates": [105.784186, 21.016981] },
  "formatted_address": "E6, Đường Phạm Hùng, Tổ dân phố 9, Phường Yên Hòa, Hà Nội, 11312, Việt Nam",
  "street": "E6 Đường Phạm Hùng",
  "ward": "Phường Yên Hòa",
  "district": null,
  "city": "Hà Nội",
  "country": "Việt Nam",
  "place_id": "497209",
  "provider": "nominatim",
  "is_empty": false,
  "updated_at": ISODate("..."),
  "expires_at": null
}
```
- **Indexes**:
  - `idx_geocode_cache_2dsphere` → `{ "location": "2dsphere" }` *(GeoJSON theo thứ tự `[longitude, latitude]` chuẩn RFC 7946)*.
  - `idx_geocode_cache_ttl` → `{ "expires_at": 1 }`, `expireAfterSeconds: 0` (MongoDB tự xóa background khi quá hạn; `expires_at = null` thì lưu vĩnh viễn cho OSM/ODbL).
- **Quy tắc `expires_at`**: `is_empty = true` → `+24h` (negative cache); `GEOCODE_CACHE_TTL_DAYS > 0` → `+N ngày`; `0` → `null` (vĩnh viễn).

### 5.3. Redis Keyspace

| Key Pattern | Kiểu | TTL | Mục đích |
| :--- | :--- | :---: | :--- |
| `device:state:{device_id}` | Hash (`id`, `name`, `lat`, `lng`, `geohash`, `speed`, `battery`, `accuracy`, `recorded_at`) | 7 ngày | Làm giàu hot state cho `GET /api/v1/devices` bằng 1 pipeline `HGETALL` |
| `devices:last_seen` | Sorted Set (score = Unix ts) | Không đặt | Theo dõi thiết bị hoạt động gần nhất |
| `devices:geo` | Geo Set (`\|lat\| <= 85.05`) | Không đặt | Chỉ mục không gian nóng trên RAM |
| `geo:addr:{geohash_8}` | String (JSON) | 24h (empty) / tối đa 30 ngày / 7 ngày (khi L2 lưu vĩnh viễn) | L1 cache (bao gồm cả alias từ L2b) |
| `geo:lock:{geohash_8}` | String (`"1"`) | 10 giây | Singleflight lock (`SET NX EX`) chống Cache Stampede |
| `geo:quota:{YYYY-MM-DD}` | Integer (`INCR`) | 48 giờ | Giới hạn trần gọi L3 provider mỗi ngày |

### 5.4. Backend dự phòng PostgreSQL/PostGIS & Chuyển đổi 2 chiều
- Hệ thống vẫn giữ schema tương đương 2 bảng (`devices`, `geocode_cache` với cột `geom GEOMETRY(Point, 4326)` đánh chỉ mục GiST) để có thể chuyển về PostgreSQL qua biến `METADATA_DB_BACKEND=postgres` và công cụ migrate 2 chiều tích hợp sẵn.

---

## 6. Đặc tả REST API (`/api/v1`)

| Method | Path | Auth | Params / Body | Response / Status |
| :--- | :--- | :--- | :--- | :--- |
| `GET` | `/api/v1/health` | Public | — | `200` (hoặc `503` degraded): `{ status, https, metadata_db_backend, components: { kafka, clickhouse, metadata_db, redis } }` |
| `POST` | `/api/v1/locations` | Device Bearer | `{ device_id (<=128), device_name?, latitude, longitude, accuracy?, altitude?, speed?, heading?, battery_level? (-1), recorded_at? }` | `202` `{ status: "queued", accepted: 1 }` · `400` invalid · `401` · `503` + `Retry-After: 5` |
| `POST` | `/api/v1/locations/batch` | Device Bearer | `{ device_id, device_name?, points: [1..500] }` (hỗ trợ `Content-Encoding: gzip`, max 2 MB) | `202` `{ status: "queued", accepted: N }` · `400` · `401` · `503` + `Retry-After: 5` |
| `GET` | `/api/v1/admin/config` | Public (ẩn key nếu chưa auth) | — | `200` `{ auth_enabled, authenticated, google_maps_api_key, pmtiles_available, pmtiles_url, metadata_db_backend, geocoder_provider, geocoder_selfhosted, search_provider, nominatim_selfhosted, photon_selfhosted, daily_geocode_limit, daily_geocode_used }` |
| `POST` | `/api/v1/admin/login` | Public | `{ username, password }` | `200` + `Set-Cookie: lt_admin_session=...; HttpOnly; Secure; SameSite=Strict; Max-Age=86400` · `401` |
| `POST` | `/api/v1/admin/logout` | Public | — | `200` xóa cookie (`Max-Age=0`) |
| `GET` | `/api/v1/devices` | Admin Cookie | `?search=&limit=100(1..500)&offset=0` | `200` `{ count, devices: [...] }` (đã làm giàu từ Redis) |
| `GET` | `/api/v1/locations` | Admin Cookie | `?device_id=&from=now-24h&to=now&limit=5000` | `200` `{ device_id, from, to, count, points, stay_points, daily_geocode_used, daily_geocode_limit }` |
| `POST` | `/api/v1/geocode/resolve` | Admin Cookie | `{ points: [{ latitude, longitude, geohash? }] }` (tối đa 100 điểm) | `200` `{ provider, items: [{ geohash, address, provider, cache_hit, quota_exceeded }], daily_geocode_used, daily_geocode_limit }` |
| `GET` | `/api/v1/geocode/search` | Admin Cookie | `?q=&engine=both\|nominatim\|photon&limit=5` | `200` `{ query, engine, nominatim?, photon? }` (tìm xuôi song song kèm `elapsed_ms`; hỗ trợ dán thẳng `lat, lng`) |
| `GET` | `/api/v1/geocode/reverse-point` | Admin Cookie | `?lat=&lng=&engine=both\|nominatim\|photon` | `200` `{ latitude, longitude, engine, nominatim?, photon? }` (tra ngược so sánh trực tiếp, không ghi đè cache) |
| `GET` | `/tiles/vietnam.pmtiles` | Public | `Range: bytes=...` | `206 Partial Content` (không nén Gzip) |

---

## 7. Thiết kế Reverse Geocoder & Chất lượng Dữ liệu

### 7.1. Ánh xạ JSON từ Provider
- **Self-hosted Nominatim** (`/reverse?format=jsonv2&lat=...&lon=...&accept-language=vi`, timeout 8s):
  - `formatted_address` ← `display_name` (đang lưu nguyên xi chuỗi trả về)
  - `street` ← `house_number + " " + road` (hoặc chỉ `road` khi thiếu số nhà)
  - `ward` ← `suburb` fallback `quarter`
  - `district` ← `city_district` fallback `county`
  - `city` ← `city` fallback `state`
  - `country` ← `country`, `place_id` ← `place_id`
- **Google Geocoding API** (`language=vi`, timeout 8s, tùy chọn): ánh xạ từ `address_components` (`street_number`, `route`, `sublocality_level_1` / `administrative_area_level_3`, `administrative_area_level_2`, `administrative_area_level_1`, `country`).

### 7.2. Đánh giá thực tế từ `geocode_cache` trên `DEMO` (Nominatim 5.3 — đã nâng cấp `IMPORT_STYLE=full` ngày `2026-12-24`)
- **Độ phủ**: `formatted_address`, `ward`, `city`, `country`: **55/55 (100%)**; `street`: **50/55 (90,9%)**; số nhà dạng số ở đầu: **10/55 (18,2%)**; `district`: **0/55** *(do OSM đã cập nhật địa giới hành chính 2 cấp mới của Việt Nam)*.
- **Vấn đề quan sát được**:
  - **87,3% (48/55)** dính `"Tổ dân phố XX"` và **100%** dính postcode 5 số + `"Việt Nam"` do lưu thẳng `display_name`.
  - Một số điểm bị snap 2D nhầm vào đối tượng phụ (`Hầm dành cho người đi bộ H11`, `Đường cao tốc Vành đai 3`, hoặc lối đi bộ không tên gây mất `street`).
  - `IMPORT_STYLE=address` bỏ POI/tên tòa nhà nổi tiếng (giảm tính nhận diện như *"Keangnam Landmark 72"*).
  - Thiếu fallback key (`town`, `village`, `hamlet`, `municipality`) cho vùng ngoại thành/tỉnh lẻ.

---

## 8. Bảo mật & Cô lập Mạng

1. **HTTPS-Only**: TLS 1.2/1.3 (không mở cổng HTTP cleartext). Mobile App chặn `http://` ở cả tầng ứng dụng, Android (`usesCleartextTraffic="false"` + cấu hình network security) và iOS (ATS `NSAllowsArbitraryLoads=false`).
2. **Private Root CA + IP-SAN**: Cấp chứng chỉ Root CA riêng và chứng chỉ server có hạn **397 ngày** (chuẩn iOS/Android), gắn `subjectAltName = IP:<SERVER_IP>`. Mobile App nạp trực tiếp CA riêng vào trust store, không tắt kiểm tra chứng chỉ SSL.
3. **Xác thực**:
   - Thiết bị: `Authorization: Bearer <DEVICE_API_TOKEN>`, so sánh constant-time chống timing attack.
   - Admin: token định dạng `{username}:{exp}:{hmac_sha256_hex}` đặt trong cookie `lt_admin_session` (`HttpOnly; Secure; SameSite=Strict; Max-Age=86400`), stateless nên scale ngang không cần sticky session.
4. **Cô lập cổng hạ tầng**:

| Service | Container | Bind Host | Cổng Container | Phạm vi |
| :--- | :--- | :--- | :--- | :--- |
| `location-server` | `lt_server` | `0.0.0.0:8443` *(host network)* | `8443` | **Public duy nhất** (HTTPS) |
| `kafka` | `lt_kafka` | `127.0.0.1:9092` | `9092` | Nội bộ |
| `clickhouse` | `lt_clickhouse` | `127.0.0.1:8123`, `19000` | `8123`, `9000` | Nội bộ |
| `mongodb` | `lt_mongodb` | `127.0.0.1:27027` *(env `MONGODB_PORT`)* | `27017` | Nội bộ |
| `redis` | `lt_redis` | `127.0.0.1:6379` | `6379` | Nội bộ |
| `nominatim` | `lt_nominatim` | `127.0.0.1:8080` | `8080` | Nội bộ |
| `photon` *(tùy chọn, `--profile photon`)* | `lt_photon` | `127.0.0.1:2322` | `2322` | Nội bộ (Photon `1.3.0` full POI, OpenSearch `3.8.0`, ~517 MiB RAM, `186 MB` index VN) |
| `postgres` *(tùy chọn)* | `lt_postgres` | `127.0.0.1:5432` | `5432` | Nội bộ (không dùng khi chọn MongoDB) |

---

## 9. Cấu hình Môi trường (`.env`)

| Nhóm | Biến chính | Giá trị mặc định / thực tế | Ghi chú |
| :--- | :--- | :--- | :--- |
| Server | `BIND_ADDR`, `RUN_MODE`, `TLS_CERT_PATH`, `TLS_KEY_PATH`, `PMTILES_DIR` | `0.0.0.0:8443`, `all` | Cấu hình địa chỉ lắng nghe, chế độ chạy, chứng chỉ TLS và thư mục bản đồ PMTiles |
| Auth | `AUTH_ENABLED`, `DEVICE_API_TOKEN`, `ADMIN_USERNAME`, `ADMIN_PASSWORD`, `ADMIN_SESSION_SECRET` | `true`, ... | Bắt buộc thay secret thật khi triển khai |
| Kafka | `KAFKA_BROKERS`, `KAFKA_TOPIC`, `KAFKA_GROUP_ID`, `BATCH_MAX_SIZE`, `BATCH_FLUSH_INTERVAL_MS` | `127.0.0.1:9092`, `locations.raw`, `5000`, `1000` | Ngưỡng flush kép: số lượng hoặc thời gian |
| ClickHouse | `CLICKHOUSE_URL`, `CLICKHOUSE_DB`, `CLICKHOUSE_USER`, `CLICKHOUSE_PASSWORD` | `http://127.0.0.1:8123`, `location_tracker` | Giao diện HTTP |
| Metadata DB | `METADATA_DB_BACKEND`, `MONGODB_URL`, `MONGODB_DB`, `DATABASE_URL` | `mongodb` (trên `DEMO`), `mongodb://127.0.0.1:27027` | Fallback mặc định nếu bỏ trống vẫn là `postgres`; cần đặt rõ `mongodb` |
| Redis | `REDIS_URL` | `redis://127.0.0.1:6379` | `maxmemory 512mb`, `allkeys-lru`, `appendonly yes` |
| Geocoder & Search | `GEOCODER_PROVIDER`, `SEARCH_PROVIDER`, `NOMINATIM_URL`, `PHOTON_URL`, `GOOGLE_MAPS_API_KEY`, `DAILY_GEOCODE_LIMIT`, `GEOCODE_CACHE_TTL_DAYS`, `GEOCODE_RADIUS_METERS`, `GEOCODE_RATE_LIMIT_PER_SEC` | `nominatim`, `both`, `http://127.0.0.1:8080`, `http://127.0.0.1:2322`, `2000`, `30`, `20.0`, `5` | Với self-hosted Nominatim có thể đặt `GEOCODE_CACHE_TTL_DAYS=0` (lưu vĩnh viễn); benchmark đối đầu xem [ARCHITECTURE.md §5.2 & §5.3](./ARCHITECTURE.md) |

---

## 10. Danh mục Tối ưu & Vấn đề Kỹ thuật Cần Xử lý (Backlog)

| Mức độ | Phân hệ | Vấn đề hiện tại | Hướng khắc phục |
| :---: | :--- | :--- | :--- |
| **Cao** | **MongoDB (`devices`)** | Upsert thiết bị đang ghi đè thẳng `last_seen_at` và tọa độ → gói GPS offline cũ đến muộn có thể làm lùi ngược vị trí mới nhất. | Dùng điều kiện so sánh thời gian (`recorded_at >= last_seen_at`) bằng update aggregation pipeline. |
| **Cao** | **MongoDB (`devices`)** | Cập nhật theo batch đang thực hiện tuần tự từng thiết bị (nhiều round-trip). | Gom thành một thao tác bulk write. |
| **Trung bình** | **Triển khai Docker** | Dịch vụ server vẫn phụ thuộc khởi động vào PostgreSQL nên chưa tắt gọn được `lt_postgres` trên `DEMO`; MongoDB chưa giới hạn cache WiredTiger. | Gỡ phụ thuộc bắt buộc vào PostgreSQL (chuyển sang profile tùy chọn), cấu hình giới hạn `--wiredTigerCacheSizeGB`, và tắt container PostgreSQL dư thừa. |
| **Trung bình** | **Reverse Geocoder (Nominatim)** | Lưu nguyên xi `display_name` dính `"Tổ dân phố"`, postcode, `"Việt Nam"`; thiếu fallback cho địa danh ngoại thành (`village`, `town`, `hamlet`, `municipality`); bỏ sót số nhà khi thiếu tên đường. | Tự ghép chuỗi địa chỉ gọn từ các trường thành phần đã tách; bổ sung fallback ngoại thành; cân nhắc chiến lược Hybrid gọi Google cho điểm dừng quan trọng. |
| **Trung bình** | **Cache L2b** | Khi nhiều ô miss L2a trong cùng request, tra cứu bán kính đang chạy tuần tự từng ô (tối đa 50 lượt/request). | Chạy song song có giới hạn độ đồng thời hoặc nâng độ phủ alias L1. |
| **Thấp** | **PostgreSQL (dự phòng)** | *(Nếu quay lại dùng Postgres)* Chỉ mục GiST tạo trên kiểu `geometry` nhưng truy vấn lại cast sang `geography` → nguy cơ bỏ qua index khi bảng lớn. | Đánh chỉ mục biểu thức trên `geography` (hoặc đổi hẳn kiểu cột), kèm job định kỳ xóa bản ghi hết hạn. |
| **Thấp** | **Cấu hình & Giám sát / UI** | Mặc định khi thiếu biến `METADATA_DB_BACKEND` vẫn rơi về `postgres`; bản đồ chưa gộp cụm điểm dừng (gây vẽ ziczac khi đứng yên trong nhà); chưa có endpoint Prometheus `/metrics`. | Đổi mặc định sang `mongodb` (nếu ngừng hỗ trợ song song); bật gộp cụm điểm dừng & lọc nhiễu `accuracy > 50m`; bổ sung metrics theo dõi ingest, Kafka lag và hit/miss cache L1/L2a/L2b/L3. |
