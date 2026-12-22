# Thiết kế Tổng thể Kiến trúc Hệ thống — Location Tracker (HLD)

- **Phiên bản**: `v3.0` *(100% Self-Hosted Stack · MongoDB Metadata & Spatial Cache — Scale 400k → >1.000.000 thiết bị)*
- **Ngày cập nhật**: `2026-12-22`
- **Tài liệu đi kèm**: Thiết kế chi tiết (module, schema, API, Redis keys, bảo mật, vận hành & backlog tối ưu) xem tại [DETAILED_DESIGN.md](./DETAILED_DESIGN.md).

---

## 1. Mục tiêu hệ thống & Bài toán quy mô

### 1.1. Yêu cầu cốt lõi
1. Tiếp nhận tọa độ GPS định kỳ từ ứng dụng di động Android & iOS qua **HTTPS-Only** (kể cả chạy nền và đồng bộ bù từ SQLite Offline Queue nén Gzip khi mất mạng).
2. Lưu trữ lịch sử tọa độ linh hoạt theo nhiều chính sách retention (**30–90 ngày**, **6 tháng–1 năm**, **nhiều năm**).
3. Cung cấp Web Admin hiển thị vị trí hiện tại, lịch sử lộ trình, điểm dừng (Stay-points), phát lại lộ trình (Replay) và địa chỉ văn bản theo nhu cầu.
4. **Tự chủ 100% (Self-hosted)** cả nền bản đồ lẫn Reverse Geocoding để loại bỏ chi phí lớn và ràng buộc lưu trữ của Google Maps Platform.

### 1.2. Ước tính tải & dung lượng (Capacity Planning)

| Quy mô thiết bị | Tần suất | Tải ghi TB | Peak (reconnect / đầu phút) | Bản ghi / ngày | Dung lượng thô (~95B/row) | Sau nén ClickHouse (~10B/row) |
| :--- | :---: | ---: | ---: | ---: | ---: | ---: |
| **400.000 user** | 1 phút/lần | ~6.670 điểm/s | 15.000 – 25.000 điểm/s | ~576 triệu | ~55 GB/ngày | **~5,5 GB/ngày** (~165 GB/tháng) |
| **400.000 user** | 5 phút/lần | ~1.333 điểm/s | 4.000 – 6.000 điểm/s | ~115 triệu | ~11 GB/ngày | **~1,1 GB/ngày** (~33 GB/tháng) |
| **1.000.000 user** | 1 phút/lần | ~16.667 điểm/s | **40.000 – 60.000+ điểm/s** | **~1,44 tỷ** | ~137 GB/ngày | **~14,4 GB/ngày** (~430 GB/tháng, ~5,2 TB/năm) |

### 1.3. 4 nút thắt kiến trúc cần loại bỏ
1. **Single-row `INSERT` contention**: 16k–60k giao dịch đơn lẻ/giây làm nghẽn fsync, phân mảnh index và cạn connection pool.
2. **Write bloat khi `UPDATE devices` trực tiếp**: 1 triệu thiết bị ping/phút tạo 1 triệu lệnh ghi/phút gây tranh chấp khóa, tăng WAL/oplog (hoặc MVCC dead tuples trên RDBMS).
3. **Thundering Herd**: Hàng trăm nghìn thiết bị bắn đồng loạt vào giây `:00` hoặc kết nối lại cùng lúc sau sự cố mạng.
4. **Chi phí & điều khoản Reverse Geocoding**: Gọi Google Geocoding API ($5/1.000 req) cho 1,44 tỷ điểm/ngày là bất khả thi về chi phí; ngoài ra ToS Google (§3.2.3b) cấm lưu lâu dài `formatted_address`.

---

## 2. Kiến trúc Tổng thể (High-Level Architecture)

Hệ thống kết hợp **CQRS (tách đường Ghi & đường Đọc)** và **Storage Polyglot** (mỗi loại dữ liệu dùng đúng công cụ tối ưu):

```mermaid
flowchart LR
    subgraph Clients["Mobile Clients (400k -> >1M)"]
        App["Flutter Android / iOS\nHTTPS-Only + Custom CA\nJitter ±5% + SQLite Queue\nGzip Batch"]
    end

    subgraph Edge["Rust Backend (Axum + Rustls HTTPS-Only)"]
        Ingest["Ingest API (RUN_MODE=ingest|all)\nValidate + Geohash-8 -> 202"]
        Query["Admin Query & Lazy Geocode API\nCookie HMAC + Stay-points"]
        Static["Web UI & Self-hosted Map\nMapLibre / Leaflet 2D + PMTiles"]
    end

    subgraph Streaming["Durable Queue & Batching"]
        Kafka[("Apache Kafka (KRaft)\nlocations.raw · LZ4\nPartition by device_id")]
        Worker["Rust Batch Worker (RUN_MODE=worker|all)\nGom 5.000 điểm hoặc 1s"]
    end

    subgraph Data["Polyglot Storage"]
        CH[("ClickHouse\nlocations (MergeTree)\n~10B/row, TTL & S3 Tier")]
        Mongo[("MongoDB 7 (Mặc định)\ndevices & geocode_cache\n2dsphere + TTL Index")]
        Redis[("Redis (allkeys-lru)\nHot State + L1 Geocode\nLock + Daily Quota")]
    end

    subgraph Geo["Self-Hosted Geocoding"]
        Nom["Nominatim 5.3 (VN)\n127.0.0.1:8080 ($0, ODbL)"]
    end

    App -- "HTTPS POST (Gzip)" --> Ingest
    Ingest -- "Async Produce" --> Kafka
    Kafka -- "Consume (Manual Commit)" --> Worker
    Worker -- "Bulk Insert" --> CH
    Worker -- "1 Pipeline" --> Redis
    Worker -- "Batch Upsert" --> Mongo

    Admin["Admin Browser"] -- "HTTPS + Range 206" --> Static
    Admin -- "HTTPS API" --> Query
    Query -- "Hot state (<1ms)" --> Redis
    Query -- "History scan" --> CH
    Query -- "L1 -> L2a -> L2b Cache" --> Mongo
    Query -. "L3 Lazy On-Demand" .-> Nom
```

---

## 3. Nguyên lý Tách Read / Write (CQRS)

Ở quy mô nhỏ (vài trăm thiết bị), không tách (1 server + 1 DB CRUD đồng bộ) vẫn chạy tốt và gọn hơn. Tuy nhiên khi nhân lên hàng trăm nghìn → triệu thiết bị, bản chất **Ghi** và **Đọc** hoàn toàn trái ngược nên cần tách riêng:

| Khía cạnh | **Nếu KHÔNG tách (CRUD đồng bộ)** | **Kiến trúc hiện tại (CÓ tách Read / Write)** |
| :--- | :--- | :--- |
| **Bảng `locations` lưu gì?** | Chứa luôn cả `address` text (~150B/dòng, lặp lại hàng nghìn lần) | **Không có cột `address`** — chỉ lưu `geohash` 8 byte → nén còn ~10B/dòng |
| **Luồng Ghi (Write Path)** | App gửi → gọi geocoder → `INSERT` lẻ → `UPDATE devices` → trả `200 OK` | Validate + `geohash-8` → đẩy Kafka → trả `202 Accepted` (**0 lần gọi geocoder**); Worker gom 5.000 điểm / 1s mới flush |
| **Luồng Đọc (Read Path)** | `SELECT` trực tiếp từ chính bảng đang chịu bão ghi | Sidebar đọc **Redis** (`<1ms`); lịch sử đọc **ClickHouse**; địa chỉ ghép **Lazy** (`L1 Redis → L2 MongoDB → L3 Nominatim`); điểm dừng tính lúc đọc |
| **Đánh đổi** | Thấy dữ liệu tức thì (0ms), nhưng 1 DB chậm kéo sập cả App lẫn Admin | **Eventual Consistency (~1s trễ)** sau khi nhận `202`, đổi lại chịu tải cao và tiết kiệm tối đa geocoding |

---

## 4. Tóm tắt Quyết định Kiến trúc (ADR)

| Mã | Quyết định | Lý do chính | Hệ quả / Ghi chú |
| :--- | :--- | :--- | :--- |
| **ADR-01** | **Rust 1 binary (`RUN_MODE=all\|ingest\|worker`)** | Không GC, p99 ổn định, RAM cực thấp (thực tế `lt_server` ~17 MiB trên `DEMO`). | Dễ chạy gộp 1 node nhỏ hoặc tách ngang `ingest`/`worker` khi scale. |
| **ADR-02** | **Apache Kafka (KRaft)** | Apache 2.0, bỏ ZooKeeper, chịu spike & backpressure chuẩn (`503 Retry-After: 5`), đảm bảo at-least-once qua manual commit. | Chấp nhận độ trễ ~1s từ lúc nhận đến lúc hiện trên UI. |
| **ADR-03** | **ClickHouse cho `locations`** | Chuyên append-only quy mô tỷ dòng (500k–1M+ rows/s/node), nén columnar ~8–12B/row, hỗ trợ sẵn Sharding & S3 Tiered Storage. | Trừu tượng qua trait `LocationRepository` để dễ thay thế nếu cần. |
| **ADR-04** | **MongoDB 7 làm Metadata & L2 Spatial Cache** | Dữ liệu `devices` & `geocode_cache` phẳng, không cần `JOIN`; MongoDB có **`2dsphere` (`$nearSphere`)** ăn thẳng index và **TTL index tự dọn cache hết hạn**. | Đổi lại WiredTiger tốn RAM nền cao hơn Postgres (~170 MiB vs ~25 MiB idle). Vẫn giữ backend PostgreSQL/PostGIS tùy chọn qua `MetadataRepository` + `--migrate`. |
| **ADR-05** | **Redis (`allkeys-lru`) làm Hot State & L1 Cache** | Gánh trạng thái nóng 1M thiết bị trong ~600 MB RAM (`<1ms`), giữ singleflight lock & quota ngày. | Tự đẩy các ô địa chỉ ít dùng khỏi RAM; dữ liệu gốc vẫn nằm ở MongoDB L2. |
| **ADR-06** | **100% Self-Hosted Map (PMTiles) & Geocoding (Nominatim)** | `$0` chi phí bản quyền, hợp pháp lưu cache vĩnh viễn theo giấy phép **ODbL**. MapLibre GL fallback tự động sang Leaflet 2D Canvas. | Số nhà/POI của OSM tại VN ít hơn Google; có thể bổ sung chiến lược Hybrid Google cho Stay-points nếu cần. |

---

## 5. Kết quả Kiểm chứng Thực tế trên Server `DEMO`

Đo đạc trên server `DEMO` (`79.137.64.34`) với **2.584 điểm GPS thực tế** từ thiết bị Android (`SM_S711B`). Chi tiết tại [analytics_report.md](./analytics_report.md).

| Chỉ số | Kết quả | Nhận xét |
| :--- | :---: | :--- |
| Tổng điểm GPS (ClickHouse) | **2.584 điểm** | 2 cụm đứng yên lớn & các đoạn di chuyển |
| Số ô Geohash-8 duy nhất | **47 ô** | Gom theo geohash giảm **98,18%** trùng lặp |
| Số lần gọi API L3 (`geocode_cache`) | **4 lần** | Chỉ **0,15%** tổng số điểm |
| Số ô phủ trên Redis L1 (`geo:addr:*`) | **13 ô** | 4 ô gốc + 9 ô lân cận do L2b spatial lookup cứu & gắn alias |
| Độ phủ trực tiếp Redis L1 | **98,07%** (`2.534/2.584`) | Nhờ L2b + Alias, tăng từ 34,4% lên **98,07%** |
| Tỉ lệ tiết kiệm gọi API | **99,85%** | Quy đổi Google API: `$12.92` → `$0.02` (và **`$0.00`** với Nominatim) |

- **Độ lệch GPS đứng yên (`speed ≤ 0.5 m/s`)**: trong nhà cao tầng (`w7epx4`) TB **7,11m** / **p95 = 15,31m**; ngoài trời thoáng (`w7eprk`) TB **1,85m** / **p95 = 3,52m** → cấu hình mặc định `GEOCODE_RADIUS_METERS=20` bám sát thực tế.
- **Tài nguyên Self-hosted**: `vietnam.pmtiles` **896 MB** (phục vụ HTTP/2 `206` trực tiếp từ Rust); `lt_nominatim` **9,70 GB** volume sau index.
- **Trạng thái Metadata DB**: Phép đo 2.584 điểm trên thực hiện khi còn chạy PostgreSQL/PostGIS; ngày **`21/12/2026`**, `DEMO` đã chuyển chính thức sang **MongoDB 7** (`METADATA_DB_BACKEND=mongodb`; chất lượng địa chỉ trả về không đổi). Đo nhanh RAM: `lt_mongodb` **~169,5 MiB**, `lt_postgres` (idle) **~25,3 MiB**, `lt_server` **~16,7 MiB**.

---

## 6. Infrastructure Sizing & Ước tính Chi phí

### 6.1. Công thức Sizing nhanh (`N` thiết bị, chu kỳ `T` giây, lưu `D` ngày)
- `RPS_avg = N / T` · `RPS_peak ≈ 3.5 × RPS_avg` *(đã có Jitter ±5% phía mobile)*
- `Disk_CH_per_replica (GB) ≈ (N × (86400 / T) × D × 12 × 1.5) / 10^9` *(12B/row nén + 50% headroom merge)*
- `Disk_Kafka_total (GB) ≈ (N × (86400 / T) × 3 × 100 × RF × 1.5) / 10^9` *(log 72h, LZ4)*
- `RAM_Redis (GB) ≈ (N × 600 / 10^9) + 2..4 GB`

### 6.2. 3 mốc cấu hình tham khảo *(kịch bản nặng: 1 phút/lần, lưu 90 ngày)*

| Mốc quy mô | Topology | Tổng vCPU | Tổng RAM | Tổng NVMe | Chi phí VPS/Bare-metal tham khảo |
| :--- | :--- | :---: | :---: | :---: | :---: |
| **50.000 user** *(~833 rps · ~78 GB CH)* | 1 node Docker Compose (`RUN_MODE=all`, 6 container) | **8 vCPU** | **16–32 GB** | **250–300 GB** | **~$35 – $65 / tháng** |
| **400.000 user (HA)** *(~6.670 rps · ~622 GB CH)* | 2 LB · 2 Ingest · 2 Worker · 3 Kafka · 2 CH (`1×2`) · 3 Mongo RS · 3 Redis Sentinel · 1–2 Nominatim | **~66 vCPU** | **~156 GB** | **~4,6 TB** | **~$280 – $480 / tháng** |
| **>1.000.000 user (Full HA)** *(~16.700 rps · ~1,55 TB CH)* | 2 LB · 4 Ingest · 4 Worker · 3 Kafka · 4 CH (`2×2`) · 3 Mongo RS · 3 Redis Sentinel · 2 Nominatim + S3 (~6 TB nếu lưu 1 năm) | **~188 vCPU** | **~472 GB** | **~11,7 TB** | **~$750 – $1.300 / tháng** |

> *Gợi ý*: Nếu chu kỳ gửi là **5 phút/lần** (hoặc bật Adaptive Stationary Heartbeat — đứng yên gửi 5–10 phút/lần), lưu lượng ghi và ổ đĩa ClickHouse giảm khoảng **60–75%**.

### 6.3. Ảnh hưởng Retention tới ổ đĩa ClickHouse *(1 bản sao — nhân 2 nếu HA `RF=2`)*

| Quy mô & Chu kỳ | 30 ngày | 90 ngày | 1 năm (30d NVMe + 335d S3) | 3 năm (Parquet S3) |
| :--- | ---: | ---: | ---: | ---: |
| **400k user · 5 phút/lần** | ~42 GB | ~125 GB | 42 GB NVMe + ~460 GB S3 | ~1,4 TB S3 |
| **400k user · 1 phút/lần** | ~207 GB | ~622 GB | 207 GB NVMe + ~2,3 TB S3 | ~7,0 TB S3 |
| **1M user · 5 phút/lần** | ~104 GB | ~311 GB | 104 GB NVMe + ~1,15 TB S3 | ~3,5 TB S3 |
| **1M user · 1 phút/lần** | ~518 GB | ~1,55 TB | 518 GB NVMe + **~5,8 TB S3** | **~17,5 TB S3** |

---

## 7. Lộ trình Mở rộng (Scaling Roadmap)

1. **Giai đoạn 1 (< 50k user — Hiện tại)**: 1 node Docker Compose (`RUN_MODE=all`) chạy trọn gói 6 container chính (`lt_server`, `lt_kafka`, `lt_clickhouse`, `lt_mongodb`, `lt_redis`, `lt_nominatim`).
2. **Giai đoạn 2 (50k – 400k user)**: Tách `lt_server` thành cụm `ingest` (sau LB) + `worker` (tăng Kafka lên 12–24 partitions); tách riêng ClickHouse NVMe; bật Redis Sentinel & MongoDB Replica Set.
3. **Giai đoạn 3 (> 1 triệu user)**: Kafka 3 brokers (`RF=3`, 24–48 partitions); ClickHouse Sharded + Replicated + S3 Tiered Storage; scale thêm replica Nominatim/Photon; cân nhắc tách riêng deployment `admin-read` khỏi `device-ingest` nếu lượng Admin lớn.
