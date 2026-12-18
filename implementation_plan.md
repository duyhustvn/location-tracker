# Kế hoạch xây dựng hệ thống Location Tracker (Scale 400k → >1 triệu User)

## 1. Kiến trúc tổng thể (Production-Ready)

Hệ thống được thiết kế để chịu tải từ quy mô nhỏ cho tới **>1.000.000 thiết bị** (tương đương **~16.700 điểm/giây TB, 50.000+ điểm/giây peak, ~1,44 tỷ dòng/ngày** ở mức 1 phút/lần) và lưu trữ linh hoạt từ **30 ngày → nhiều năm**.

```mermaid
flowchart LR
    subgraph Mobile["Mobile App (Flutter: Android & iOS)"]
        UI["UI Cấu hình & Log"]
        BG["Background Location\n(Foreground Service / iOS Always)\n+ Random Jitter"]
        Q["Offline Queue (SQLite)\nGzip Batch"]
        HTTPS["HTTPS-Only Client\n(TLS 1.2/1.3 + Custom CA)"]
        UI --> BG --> Q --> HTTPS
    end

    subgraph Edge["Rust Ingestion & Query Service (HTTPS/TLS)"]
        Ingest["POST /api/v1/locations/batch\n(Auth + Validate + Geohash-8)\n-> 202 Accepted"]
        Query["Admin Query & Lazy Geocode API\n(Auth + Rate Limit + Daily Cap)"]
        WebUI["Admin Web UI\n(Google Maps + Lịch sử lộ trình)"]
    end

    subgraph Stream["Streaming & Batch Worker"]
        Kafka[("Apache Kafka (KRaft)\nTopic: locations.raw\nPartition by device_id")]
        Worker["Rust Batch Flusher Worker\n(Gom 5.000 điểm hoặc 1s)"]
    end

    subgraph Storage["Storage Layer (Tách nóng / lạnh / không gian)"]
        CH[("ClickHouse\nBảng locations (MergeTree)\nNén ~10B/row, TTL & S3 Tier")]
        PG[("PostgreSQL + PostGIS\nBảng devices & geocode_cache\nSpatial Index ST_DWithin")]
        Redis[("Redis\nHot Device State + L1 Geocode Cache\n+ SETNX Lock + Daily Cap")]
    end

    GeoAPI["Geocoder Provider\n(Google Geocoding API /\nSelf-hosted OSM Nominatim)"]

    HTTPS -- "HTTPS POST JSON" --> Ingest
    Ingest -- "Produce Async" --> Kafka
    Kafka -- "Consume Batch" --> Worker
    Worker -- "Bulk Insert (HTTP RowBinary/JSONEachRow)" --> CH
    Worker -- "Pipeline HSET/GEOADD (vị trí mới nhất)" --> Redis
    Worker -- "Batch Upsert metadata thiết bị" --> PG

    Browser["Trình duyệt Admin"] -- "HTTPS" --> WebUI
    WebUI --> Query
    Query -- "Vị trí hiện tại" --> Redis
    Query -- "Lịch sử tọa độ" --> CH
    Query -- "Tra cache địa chỉ (Geohash-8 + 20m)" --> Redis
    Query --> PG
    Query -. "Lazy On-Demand khi cache miss" .-> GeoAPI
```

### Cấu trúc thư mục trong `/home/vbox/projects/location`

```text
/home/vbox/projects/location/
├── implementation_plan.md          # Tài liệu kế hoạch này
├── docker-compose.yml              # Apache Kafka (KRaft), ClickHouse, PostgreSQL+PostGIS, Redis, Kafka UI
├── mobile_app/                     # Ứng dụng Flutter (Android & iOS)
│   ├── android/                    # Foreground Service, Network Security Config (no cleartext)
│   ├── ios/                        # Info.plist (Always Location, UIBackgroundModes, strict ATS)
│   ├── lib/
│   │   ├── main.dart
│   │   ├── models/                 # LocationPoint, TrackerConfig, SyncLog
│   │   ├── services/
│   │   │   ├── config_service.dart
│   │   │   ├── database_service.dart       # Offline queue + local logs (sqflite)
│   │   │   ├── api_client.dart             # HTTPS-only + Custom CA PEM + Gzip + Bearer Token
│   │   │   └── background_tracker.dart     # Background service + periodic location + jitter
│   │   └── screens/
│   │       ├── home_screen.dart            # Nhập IP/Port/Interval/Token/CA, Start/Stop, trạng thái
│   │       └── logs_screen.dart            # Lịch sử gửi gần nhất & hàng đợi offline
│   └── test/
├── server/                         # Rust Backend (1 binary hỗ trợ 3 mode: all | ingest | worker)
│   ├── Cargo.toml
│   ├── migrations/
│   │   ├── postgres/               # Schema devices + geocode_cache (PostGIS)
│   │   └── clickhouse/             # Schema locations (MergeTree + ZSTD/Delta/Gorilla + TTL)
│   ├── src/
│   │   ├── main.rs                 # CLI mode (all/ingest/worker), Axum HTTPS (rustls), graceful shutdown
│   │   ├── config.rs               # Cấu hình qua ENV (TLS, Kafka, ClickHouse, PG, Redis, Auth, Geocoder)
│   │   ├── auth.rs                 # Bearer API Token (device) + Admin session/login middleware
│   │   ├── models.rs               # DTOs + tính toán Geohash-8
│   │   ├── kafka/
│   │   │   ├── producer.rs         # Kafka producer (key = device_id, compression = lz4/zstd)
│   │   │   └── consumer.rs         # Kafka Batch Flusher Worker (5.000 điểm hoặc 1s -> flush + commit)
│   │   ├── storage/
│   │   │   ├── mod.rs              # Trait LocationRepository (dễ mở rộng/test)
│   │   │   ├── clickhouse.rs       # Bulk insert & query lịch sử tọa độ
│   │   │   ├── postgres.rs         # Devices metadata + PostGIS geocode_cache (ST_DWithin 20m)
│   │   │   └── redis.rs            # Hot device state + L1 geocode cache + SETNX + daily quota counter
│   │   ├── geocoder/
│   │   │   ├── mod.rs              # Trait GeocoderProvider + Lazy resolver + Stay-point detection
│   │   │   ├── google.rs           # Google Geocoding API provider
│   │   │   └── nominatim.rs        # OSM / Self-hosted Nominatim provider ($0 test/fallback)
│   │   └── routes/
│   │       ├── mod.rs
│   │       ├── ingest.rs           # POST /api/v1/locations, POST /api/v1/locations/batch, GET /health
│   │       ├── admin_api.rs        # GET /devices, GET /locations, POST /geocode/resolve, login/logout
│   │       └── web.rs              # Serve Admin Web UI + runtime public config
│   ├── static/                     # Admin Dashboard (Google Maps)
│   │   ├── index.html
│   │   ├── app.js                  # Google Maps Polyline, Markers, Stay-points, Lazy Geocode, Replay
│   │   └── styles.css
│   └── scripts/
│       └── gen_certs.sh            # Script tạo Private Root CA + Server Cert gắn IP SAN (HTTPS cho IP)
└── README.md                       # Hướng dẫn TLS, Docker Compose, chạy Rust server & build Flutter
```

---

## 2. Chi tiết tầng Backend (Rust) & Hạ tầng chịu tải >1 triệu User

### 2.1. Vai trò từng thành phần trong `docker-compose.yml`
1. **Apache Kafka (KRaft mode — không cần ZooKeeper)**:
   - Topic `locations.raw` (partition theo `device_id` để đảm bảo thứ tự điểm của từng thiết bị & cho phép chạy nhiều Worker song song).
   - Nén `lz4` trên wire, lưu durable trên đĩa → khi Rust worker restart hoặc ClickHouse bảo trì, dữ liệu không bị mất.
2. **ClickHouse** *(Lưu bảng lịch sử `locations`)*:
   - Engine `MergeTree`, `PARTITION BY toYYYYMM(recorded_at)`, `ORDER BY (device_id, recorded_at)`.
   - Codec nén chuyên dụng cho GPS:
     - `recorded_at`: `Delta, ZSTD`
     - `latitude`, `longitude`: `Gorilla, ZSTD`
     - `geohash`: `FixedString(8)`
     - → Dung lượng thực tế chỉ còn **~8–12 bytes/dòng**.
   - **Chiến lược lưu trữ đa mốc thời gian**:
     - `30 – 90 ngày`: Dùng sẵn `TTL recorded_at + INTERVAL 90 DAY DELETE` (cấu hình được).
     - `6 tháng – 1 năm`: Hỗ trợ cấu hình ClickHouse **Storage Policy (Tiered Storage)** tự đẩy part >30 ngày sang **S3 / MinIO / Cloudflare R2** (rẻ gấp 10x SSD, SQL không đổi).
     - `Nhiều năm`: Export định kỳ dữ liệu >1 năm ra **Parquet trên S3** (có thể kết hợp rút gọn điểm đứng yên/thẳng hàng).
3. **PostgreSQL + PostGIS** *(Lưu `devices` & `geocode_cache`)*:
   - `devices`: Thông tin thiết bị (`id`, `name`, `created_at`, `last_seen_at`, `last_lat`, `last_lng`). Chỉ cập nhật định kỳ/gộp batch từ Worker để tránh MVCC bloat.
   - `geocode_cache`:
     - `geohash VARCHAR(12) PRIMARY KEY` (Geohash-8 ≈ 38m × 19m)
     - `geom GEOMETRY(Point, 4326)` với **GiST Spatial Index** (tìm cache lân cận trong bán kính **20m** qua `ST_DWithin` khắc phục lỗi biên ô Geohash)
     - `formatted_address`, `street`, `ward`, `district`, `city`, `country`, `place_id`, `provider`, `expires_at`, `updated_at`.
4. **Redis**:
   - **Hot Device State**: `HSET device:state:<id>` + `GEOADD devices:geo` — 1 triệu thiết bị chỉ tốn ~500 MB RAM, Admin xem vị trí hiện tại trong `<1ms`.
   - **L1 Geocode Cache**: `geo:addr:<geohash_8>` (TTL cấu hình được).
   - **Singleflight Lock (`SETNX`)**: Tránh nhiều request gọi trùng Geocoding API cho cùng 1 ô Geohash.
   - **Daily Quota Counter**: Đếm số lần gọi Google API trong ngày, tự chặn khi chạm `DAILY_GEOCODE_LIMIT`.

### 2.2. Chiến lược Reverse Geocoding: Lazy On-Demand + Spatial Cache
- **Trong luồng Ingest**: **0 lần gọi Geocoding API** — Rust chỉ tính `geohash_8` tại chỗ (~micro giây) và lưu kèm tọa độ.
- **Khi Admin mở thiết bị & chọn khoảng thời gian trên Google Maps**:
  1. **Tức thì (~20ms)**: Load các điểm từ ClickHouse → vẽ ngay **Polyline lộ trình + Markers** trên bản đồ (không chờ địa chỉ).
  2. **Tra Cache hàng loạt (~5ms)**: Gom các `geohash_8` duy nhất → tra Redis → tra tiếp PostgreSQL/PostGIS (`geohash` hoặc `ST_DWithin(20m)`). Các điểm có cache hiện địa chỉ ngay lập tức (**$0**).
  3. **Resolve On-Demand cho ô còn thiếu**:
     - **Tự động thông minh**: Tự động resolve điểm bắt đầu, điểm kết thúc, và các **điểm dừng (Stay points)** trong khoảng thời gian đã chọn; hoặc khi Admin click trực tiếp vào 1 điểm trên bản đồ / bảng.
     - **Nút "Tra địa chỉ toàn bộ lộ trình"**: Admin chủ động bấm khi muốn resolve toàn bộ ô `geohash_8` còn thiếu trong khoảng thời gian đang xem.
     - Toàn bộ đi qua `POST /api/v1/geocode/resolve` có **Singleflight + Rate Limit + `DAILY_GEOCODE_LIMIT`**.
  4. **Hỗ trợ đa Provider qua ENV**:
     - `GEOCODER_PROVIDER=google` (Google Geocoding API — chính xác số nhà/ngõ hẻm VN, hỗ trợ `GEOCODE_CACHE_TTL_DAYS=30` để tuân thủ chính sách cache).
     - `GEOCODER_PROVIDER=nominatim` (OSM / Self-hosted Nominatim URL — $0 chi phí, tiện test ngay hoặc tự host bản đồ VN).

### 2.3. Bảo mật, HTTPS-Only & Xác thực
- **HTTPS-Only (Rust `axum-server` + `rustls`)**: Không mở cổng HTTP cleartext.
- **Script `server/scripts/gen_certs.sh`**: Tạo **Private Root CA (`ca.pem`)** + **Server Certificate (`server.pem`, `server.key`)** có `subjectAltName = IP:<server_ip>,IP:127.0.0.1,DNS:localhost` để app Android/iOS kết nối HTTPS qua IP an toàn tuyệt đối (không bỏ qua kiểm tra SSL).
- **Xác thực (bật/tắt linh hoạt qua ENV)**:
  - **Device API**: Header `Authorization: Bearer <DEVICE_API_TOKEN>` cho `/api/v1/locations*`.
  - **Admin Web UI & Admin API**: Đăng nhập bằng tài khoản/mật khẩu (`ADMIN_USERNAME`, `ADMIN_PASSWORD`) cấp cookie `HttpOnly; Secure; SameSite=Strict` (có thể tắt bằng `AUTH_ENABLED=false` khi test nội bộ).

### 2.4. REST API Endpoints
| Method | Endpoint | Auth | Mô tả |
| :--- | :--- | :--- | :--- |
| `GET` | `/api/v1/health` | Public | Kiểm tra kết nối HTTPS & tình trạng Kafka/ClickHouse/PG/Redis |
| `POST` | `/api/v1/locations` | Device Token | Nhận 1 điểm vị trí → đẩy vào Kafka → `202 Accepted` |
| `POST` | `/api/v1/locations/batch` | Device Token | Nhận mảng nhiều điểm (hỗ trợ `Content-Encoding: gzip`) → Kafka → `202 Accepted` |
| `POST` | `/api/v1/admin/login` | Public | Đăng nhập Admin Web UI (set Secure HttpOnly cookie) |
| `POST` | `/api/v1/admin/logout` | Admin | Đăng xuất |
| `GET` | `/api/v1/devices` | Admin | Danh sách thiết bị + vị trí mới nhất (đọc từ Redis/PG) |
| `GET` | `/api/v1/locations` | Admin | Query lịch sử điểm theo `device_id`, `from`, `to`, `limit` + ghép sẵn địa chỉ đã cache |
| `POST` | `/api/v1/geocode/resolve` | Admin | Lazy On-Demand resolve địa chỉ cho danh sách tọa độ/geohash chưa có cache |
| `GET` | `/` | Admin UI | Trang quản trị Google Maps Dashboard |

---

## 3. Chi tiết Mobile App (Flutter — Android & iOS)

### 3.1. Tính năng & Giao diện
- **Màn hình chính (Dashboard & Cấu hình)**:
  - Nhập **Server IP / Hostname** và **Port** (mặc định `8443`). Validate chặt chỉ cho phép `https://`, chặn mọi URL `http://`.
  - Nhập **Interval** (giây/phút, tối thiểu 10s, mặc định 60s) + tự động áp dụng **Random Jitter (±5%)** để tránh 1 triệu thiết bị gửi đồng loạt đúng giây `:00`.
  - Nhập **Device ID / Tên thiết bị** và **Bearer API Token**.
  - Mục **Chứng chỉ Root CA (`.pem`)**: Cho phép chọn file hoặc dán nội dung `ca.pem` từ server để đưa vào `SecurityContext` của `HttpClient` (giữ nguyên xác thực TLS chặt chẽ).
  - Nút **Test kết nối HTTPS**, nút **Bắt đầu / Dừng theo dõi**, và thẻ trạng thái trực tiếp (trạng thái service, tọa độ gần nhất, số điểm chờ trong Offline Queue, kết quả gửi gần nhất).
- **Màn hình Log lịch sử gửi**:
  - Danh sách 200 lần gửi gần nhất (thời gian, tọa độ, trạng thái `SENT` / `QUEUED` / `FAILED`, mã HTTP / lỗi).
  - Nút **Sync Now** đẩy ngay hàng đợi offline & nút xóa log.

### 3.2. Chạy nền (Background Tracking)
- **Android**:
  - Dùng `flutter_background_service` + `geolocator` chạy **Foreground Service** với `foregroundServiceType="location"` (tương thích Android 14/15+), hiển thị persistent notification.
  - Xin đầy đủ quyền vị trí nền, foreground service, notification; nhắc người dùng tắt Battery Optimization để timer chạy ổn định khi tắt màn hình.
  - `AndroidManifest.xml`: `android:usesCleartextTraffic="false"` + `network_security_config.xml` chặn hoàn toàn HTTP cleartext.
- **iOS**:
  - Cấu hình đầy đủ `Info.plist`: `NSLocationWhenInUseUsageDescription`, `NSLocationAlwaysAndWhenInUseUsageDescription`, `UIBackgroundModes` (`location`, `fetch`), giữ nguyên **ATS nghiêm ngặt** (không bật `NSAllowsArbitraryLoads`).
  - Dùng `CLLocationManager` (`allowsBackgroundLocationUpdates = true`, `pausesLocationUpdatesAutomatically = false`) kết hợp throttle theo đúng `interval` người dùng cấu hình (vì iOS sẽ suspend timer thuần khi tắt màn hình).
  - *(Lưu ý build)*: Trên máy Linux hiện tại sẽ build & kiểm thử hoàn chỉnh APK Android; dự án iOS sẽ được cấu hình chuẩn xác toàn bộ để mở Xcode build `.ipa` ngay trên macOS/CI.

### 3.3. Hàng đợi Offline (Offline Queue)
- Lưu local bằng **SQLite (`sqflite`)** gồm bảng `pending_locations` và `sync_logs`.
- Khi đến nhịp `interval`: lấy GPS → ghi vào `pending_locations` → nếu có mạng, gom batch (tối đa 50 điểm/lần, nén **gzip**) gửi `POST https://<ip>:<port>/api/v1/locations/batch`.
- Khi server trả `202`/`200` → xóa khỏi queue; khi mất mạng hoặc server trả `503` → giữ nguyên trong queue, tự động gửi bù theo exponential backoff khi mạng có lại (`connectivity_plus`).

---

## 4. Giao diện quản trị Web (Google Maps)
Serve trực tiếp từ Rust server tại `https://<ip>:<port>/`:
- Cấu hình `GOOGLE_MAPS_API_KEY` qua ENV của Rust server **hoặc** nhập trực tiếp tại modal Settings trên UI (lưu `localStorage`).
- **Sidebar thiết bị**: Tìm kiếm, chọn thiết bị, hiển thị trạng thái online & tọa độ gần nhất từ Redis.
- **Bộ lọc thời gian**: Chọn nhanh (`1h`, `Hôm nay`, `24h`, `7 ngày`) hoặc chọn `Từ ngày/giờ` – `Đến ngày/giờ`.
- **Hiển thị lịch sử trên Google Maps**:
  - Vẽ **Polyline** lộ trình kèm mũi tên hướng di chuyển.
  - Đánh dấu **Điểm đầu (xanh lá)**, **Điểm cuối/hiện tại (đỏ)**, **Điểm dừng Stay-points**, và các **Điểm lịch sử** (bật/tắt markers).
  - Click bất kỳ điểm nào mở **InfoWindow**: tọa độ, **địa chỉ cụ thể** (từ cache hoặc tự động Lazy Geocode ngay khi click!), thời gian, tốc độ, độ chính xác, mức pin.
  - **Bảng điểm lịch sử** đồng bộ click-to-pan + nút **"Tra địa chỉ toàn bộ lộ trình"** + thanh **Replay lộ trình** + **Auto-refresh**.

---

## 5. Kế hoạch triển khai & Kiểm thử (Verification Plan)

1. **Bước 1 — Hạ tầng Docker Compose & TLS**:
   - Tạo `docker-compose.yml` (Apache Kafka KRaft, ClickHouse, PostgreSQL+PostGIS, Redis) và `server/scripts/gen_certs.sh`.
   - Khởi động stack Docker, xác nhận tất cả dịch vụ healthy và chạy migrations cho ClickHouse + PostgreSQL/PostGIS.
2. **Bước 2 — Backend Rust (`server/`)**:
   - Triển khai Ingest API (HTTPS `rustls`), Auth middleware, Kafka Producer, Kafka Batch Flusher Worker, ClickHouse + Postgres/PostGIS + Redis repositories, Lazy Geocoder (Google + Nominatim + Daily Cap + Singleflight).
   - Chạy `cargo test` và integration smoke test end-to-end (`curl --cacert ca.pem` đẩy batch HTTPS → Kafka → Batch Flusher → ClickHouse/Redis/PG → query lịch sử + resolve geocode).
3. **Bước 3 — Admin Dashboard Google Maps (`server/static/`)**:
   - Xây dựng giao diện login + dashboard Google Maps (Polyline, Markers, InfoWindow kèm địa chỉ Lazy Geocode, Timeline Replay, Settings Google Maps API Key).
   - Kiểm tra phục vụ giao diện qua HTTPS và kiểm tra API trả dữ liệu chuẩn.
4. **Bước 4 — Mobile App Flutter (`mobile_app/`)**:
   - Khởi tạo project Flutter, cấu hình Android (Foreground Service, no cleartext) và iOS (`Info.plist`, Always Location, strict ATS).
   - Triển khai màn hình cấu hình, Custom CA PEM import, HTTPS-only `ApiClient`, SQLite Offline Queue, Background Tracker (+ Jitter), màn hình Logs.
   - Chạy `flutter analyze`, `flutter test`, và build `flutter build apk --debug` xác nhận biên dịch thành công hoàn chỉnh.
5. **Bước 5 — Tài liệu (`README.md`)**:
   - Viết hướng dẫn từng bước: tạo cert TLS cho IP, khởi chạy Docker & Rust server, cài APK lên điện thoại Android / build iOS trên macOS, nhập IP & `ca.pem`, và test thực tế trên Google Maps.
