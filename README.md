# Location Tracker (Flutter Android/iOS + Rust + Kafka + ClickHouse + PostGIS + Redis)

Hệ thống theo dõi vị trí GPS định kỳ (chạy nền Android & iOS, **HTTPS-only**, hàng đợi offline SQLite) kết hợp backend Rust chịu tải cao (hướng tới quy mô **400k → >1 triệu user**) và giao diện quản trị **Google Maps** hiển thị lịch sử lộ trình + giải mã địa chỉ tiết kiệm chi phí (**Lazy On-Demand Reverse Geocoding**).

---

## 1. Kiến trúc tổng quan

- **Mobile App (`mobile_app/`, Flutter Android & iOS)**:
  - Cho phép nhập **IP/Hostname server**, **Port**, **Interval (giây)**, **Device ID/Name**, **Bearer API Token**, và import **Root CA (`.pem`)**.
  - **HTTPS-only**: Chặn hoàn toàn HTTP cleartext ở cả UI, Dart `HttpClient`, Android (`usesCleartextTraffic="false"` + `network_security_config.xml`) và iOS (strict ATS). Không bao giờ tắt kiểm tra chứng chỉ TLS.
  - **Chạy nền**: Android Foreground Service (`foregroundServiceType="location"`) và iOS `CLLocationManager` Always Location (`UIBackgroundModes: location`).
  - **Random Jitter (±5%)** + **Offline Queue (SQLite)** + **Gzip Batch Upload** tự gửi bù khi có mạng trở lại.
  - **Log UI**: Xem 200 lần gửi gần nhất, số điểm chờ trong hàng đợi và nút gửi bù ngay.
- **Rust Server (`server/`, Axum + `rustls` HTTPS-only)**:
  - 1 binary hỗ trợ 3 chế độ qua `RUN_MODE`: `all` (dev/single-node), `ingest` (chỉ nhận HTTPS API + Admin UI), `worker` (chỉ chạy Kafka Batch Flusher Worker).
  - **Apache Kafka (KRaft)**: Đệm ingest bền vững, partition theo `device_id`.
  - **ClickHouse**: Lưu bảng lịch sử `locations` (nén Gorilla/Delta/ZSTD còn ~8–12 bytes/dòng, TTL 90 ngày, sẵn sàng nâng cấp S3 Tiered Storage cho 6 tháng – nhiều năm).
  - **PostgreSQL + PostGIS**: Lưu bảng `devices` và bảng `geocode_cache` (kèm GiST Spatial Index `ST_DWithin(20m)`).
  - **Redis**: Trạng thái nóng thiết bị (`device:state:*`, `devices:last_seen`, `devices:geo`), L1 Geocode Cache (`MGET`), Singleflight Lock (`SETNX`), và bộ đếm hạn mức ngày (`DAILY_GEOCODE_LIMIT`).
  - **Admin Dashboard Self-Hosted (`server/static/`)**: Mặc định chạy **100% Self-hosted (MapLibre GL JS + `vietnam.pmtiles` + font tiếng Việt & sprites nội bộ, không cần Google Maps API Key)** kèm tùy chọn chuyển sang **Google Maps** nếu nhập Key; vẽ Polyline, điểm đầu/cuối, điểm dừng (Stay points), Lazy Geocode khi click điểm hoặc tra toàn lộ trình, và thanh Replay.
  - **Self-hosted Nominatim (`lt_nominatim`)**: Đổi tọa độ → địa chỉ ngay trên server (`127.0.0.1:8080`, bản đồ VN, `$0` tiền API, lưu DB vĩnh viễn hợp pháp theo ODbL).

---

## 2. Triển khai lên Server Public bằng Docker Compose (1 lệnh)

> **Bảo mật mặc định**: `docker-compose.yml` chỉ mở duy nhất cổng **HTTPS `8443`** ra Internet; toàn bộ **Kafka, ClickHouse, PostgreSQL/PostGIS, Redis** chỉ bind trên `127.0.0.1` và giao tiếp qua mạng nội bộ Docker.

### Bước 1: Copy dự án lên server public (chỉ cần `docker-compose.yml` và thư mục `server/`)
```bash
scp -r docker-compose.yml server user@<PUBLIC_IP>:/opt/location-tracker/
ssh user@<PUBLIC_IP>
cd /opt/location-tracker
```

### Bước 2: Tạo chứng chỉ TLS gắn IP Public của server
```bash
cd server
./scripts/gen_certs.sh <PUBLIC_IP>
# Nếu có domain riêng có thể truyền thêm: ./scripts/gen_certs.sh <PUBLIC_IP> track.yourdomain.com
```
File `server/certs/ca.pem` là chứng chỉ Root CA để bạn tải về và import vào app Flutter.

### Bước 3: Cấu hình mật khẩu & API Key trong `server/.env`
```bash
cp .env.example .env
nano .env
```
Nhớ đổi các giá trị bảo mật trước khi chạy public:
- `DEVICE_API_TOKEN` (mật khẩu token cho app mobile)
- `ADMIN_USERNAME`, `ADMIN_PASSWORD`, `ADMIN_SESSION_SECRET`
- `GOOGLE_MAPS_API_KEY` (hiển thị Google Maps & Reverse Geocoding nếu chọn `GEOCODER_PROVIDER=google`)

*(Nếu đổi mật khẩu DB `POSTGRES_PASSWORD` / `CLICKHOUSE_PASSWORD`, đặt thêm cùng giá trị đó vào file `.env` ở thư mục gốc ngang hàng `docker-compose.yml`).*

### Bước 4: Tải dữ liệu bản đồ Self-hosted (Việt Nam) & khởi chạy toàn bộ stack
```bash
cd /opt/location-tracker
# 1. Trích xuất bản đồ Vector Việt Nam (~900 MB, ~30 giây) -> server/tiles/vietnam.pmtiles
./server/scripts/download_vietnam_pmtiles.sh
# 2. Tải dữ liệu OSM Việt Nam (~320 MB) để Self-hosted Nominatim import offline
curl -fSL https://download.geofabrik.de/asia/vietnam-latest.osm.pbf -o server/tiles/vietnam-latest.osm.pbf
# 3. Trỏ server/.env về Self-hosted Nominatim & lưu cache vĩnh viễn (ODbL):
#    NOMINATIM_URL=http://127.0.0.1:8080
#    GEOCODE_CACHE_TTL_DAYS=0
#    GEOCODE_RATE_LIMIT_PER_SEC=50
#    DAILY_GEOCODE_LIMIT=1000000

sudo ufw allow 8443/tcp
docker compose up -d --build
docker compose ps
```
Kiểm tra hoạt động:
```bash
curl --cacert server/certs/ca.pem https://<PUBLIC_IP>:8443/api/v1/health
```
Mở trang quản trị bản đồ Self-hosted tại `https://<PUBLIC_IP>:8443/` *(không cần Google Maps API Key)*.

---

## 2b. Chạy phát triển Local (Dev Mode)

### Bước 1: Tạo chứng chỉ HTTPS local
```bash
cd server
./scripts/gen_certs.sh 192.168.1.50 10.0.2.2
```
### Bước 2: Chạy riêng hạ tầng DB/Kafka/Redis và chạy Rust local
```bash
docker compose up -d kafka clickhouse postgres redis
cd server && cp -n .env.example .env && cargo run
```

---

## 3. Build & Cài đặt Mobile App (Flutter)

### Android (trực tiếp trên Linux / macOS / Windows)
```bash
cd mobile_app
flutter pub get
flutter build apk --debug
# APK output: build/app/outputs/flutter-apk/app-debug.apk
```
- Nếu test bằng **Android Emulator**: nhập Server IP = `10.0.2.2`, Port = `8443`.
- Nếu test bằng **điện thoại thật cùng Wi-Fi**: chạy `./server/scripts/gen_certs.sh <IP_LAN_MAY_TINH>`, chép `server/certs/ca.pem` sang điện thoại (hoặc dán nội dung PEM vào ô Root CA trong app), nhập Server IP = `<IP_LAN_MAY_TINH>`, Port = `8443`, và bấm **Test HTTPS**.

### iOS (yêu cầu macOS + Xcode)
```bash
cd mobile_app
flutter pub get
cd ios && pod install && cd ..
flutter build ios --release
```
Mọi cấu hình iOS (`Info.plist`: Always Location, `UIBackgroundModes: location/fetch/processing`, strict ATS HTTPS-only) đã được thiết lập sẵn trong `mobile_app/ios/Runner/Info.plist`.

---

## 4. API Reference nhanh

| Method | Endpoint | Auth | Mô tả |
| :--- | :--- | :--- | :--- |
| `GET` | `/api/v1/health` | Public | Trạng thái Kafka, ClickHouse, Postgres/PostGIS, Redis |
| `POST` | `/api/v1/locations` | `Bearer <DEVICE_API_TOKEN>` | Gửi 1 điểm tọa độ JSON → Kafka (`202 Accepted`) |
| `POST` | `/api/v1/locations/batch` | `Bearer <DEVICE_API_TOKEN>` | Gửi mảng điểm (hỗ trợ `Content-Encoding: gzip`) → Kafka (`202 Accepted`) |
| `POST` | `/api/v1/admin/login` | Public | Đăng nhập Admin (set cookie `HttpOnly; Secure; SameSite=Strict`) |
| `GET` | `/api/v1/devices` | Admin Cookie | Danh sách thiết bị kèm trạng thái nóng từ Redis |
| `GET` | `/api/v1/locations?device_id=...&from=...&to=...` | Admin Cookie | Lịch sử điểm từ ClickHouse + địa chỉ từ Cache + Stay points |
| `POST` | `/api/v1/geocode/resolve` | Admin Cookie | Lazy On-Demand Reverse Geocode (Redis L1 → PostGIS L2 → Provider L3) |

---

## 5. Chuyển đổi & So sánh PostgreSQL/PostGIS ↔ MongoDB (Repository Pattern)

Hệ thống áp dụng **Repository + Factory Pattern (`trait MetadataRepository`)** cho tầng metadata thiết bị (`devices`) và spatial geocode cache (`geocode_cache` — PostGIS `ST_DWithin(20m)` hoặc MongoDB `2dsphere` `$nearSphere(20m)` + TTL index). Toàn bộ tầng nghiệp vụ không phụ thuộc DB cụ thể.

### Bước 1: Bật MongoDB song song (đã có sẵn trong `docker-compose.yml`)
```bash
docker compose up -d mongodb
```

### Bước 2: Migrate dữ liệu qua lại 2 chiều bằng 1 lệnh
```bash
# Trên Docker (server public):
sudo docker exec lt_server /app/location-server --migrate pg-to-mongo
# Hoặc chiều ngược lại:
sudo docker exec lt_server /app/location-server --migrate mongo-to-pg

# Hoặc chạy ở máy local:
make migrate-pg-to-mongo
```

### Bước 3: Đổi 1 dòng trong `server/.env` & khởi động lại `lt_server`
```env
METADATA_DB_BACKEND=mongodb   # hoặc postgres
MONGODB_URL=mongodb://127.0.0.1:27027
MONGODB_DB=location_tracker
```
```bash
docker compose up -d --no-build --force-recreate location-server
```
Kiểm tra DB đang chạy qua `GET /api/v1/health` (`"metadata_db_backend": "mongodb"` hoặc `"postgres"`).

---

## 6. Mở rộng sang 6 tháng / 1 năm / Nhiều năm (ClickHouse)
Xem chú thích trong `server/migrations/clickhouse/001_init.sql`:
- **30–90 ngày**: Điều chỉnh `TTL toDateTime(recorded_at) + INTERVAL 90 DAY DELETE`.
- **6 tháng – 1 năm**: Gắn S3/MinIO Storage Policy (`TO VOLUME 's3_cold'`) để tự đẩy dữ liệu > 30 ngày từ NVMe sang Object Storage giá rẻ mà không đổi câu SQL.
- **Nhiều năm**: Export định kỳ dữ liệu > 1 năm ra Apache Parquet trên S3/MinIO.
