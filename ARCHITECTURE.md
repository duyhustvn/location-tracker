# Thiết kế Tổng thể Kiến trúc Hệ thống — Location Tracker (HLD)

- **Phiên bản**: `v3.1` *(100% Self-Hosted Stack · MongoDB Metadata & Spatial Cache · Hybrid Nominatim + Photon Geocoding — Scale 400k → >1.000.000 thiết bị)*
- **Ngày cập nhật**: `2026-12-24`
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

    subgraph Geo["Self-Hosted Geocoding (Hybrid)"]
        Nom["Nominatim 5.3 (VN)\n127.0.0.1:8080 · Reverse ($0, ODbL)"]
        Pho["Photon 1.3.0 (VN, OpenSearch 3.8)\n127.0.0.1:2322 · Forward Search ($0)"]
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
    Query -. "L3 Reverse On-Demand" .-> Nom
    Query -. "Forward Place Search" .-> Pho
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
| **ADR-07** | **Hybrid Geocoding: Photon `1.3.0` (Forward Search) + Nominatim `5.3` (Reverse)** | Cả 2 cùng dùng dữ liệu **Vietnam `IMPORT_STYLE=full`** (`12/2026`, địa giới 2 cấp mới + **đầy đủ POI**): **Photon `1.3.0` (OpenSearch 3.8, Java 21)** chỉ **`186 MB`** (`480.160` docs), bắt cực chuẩn POI & đường không dấu Hà Nội (`Landmark 72` `69,8 ms` vs Nominatim `608,4 ms`); **Nominatim** chi tiết hơn khi tra ngược (đủ ngõ, tổ dân phố, postcode). | Chi phí tăng thêm rất nhỏ so với `address`-only: `lt_nominatim` `9,1 → 9,6 GB` (+0,5 GB), `lt_photon` `112 → 186 MB` (+74 MB). |

---

## 5. Kết quả Kiểm chứng Thực tế trên Server `DEMO`

### 5.1. Hiệu quả Cache & Độ lệch GPS (`2.584` điểm thực tế)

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
- **Tài nguyên Self-hosted**: `vietnam.pmtiles` **896 MB – 1,2 GB** (phục vụ HTTP/2 `206` trực tiếp từ Rust); `lt_nominatim` **9,70 GB** volume sau index; `lt_photon` **252 MB** index Việt Nam.

### 5.2. Benchmark Metadata DB: PostgreSQL/PostGIS vs MongoDB 7 (`2026-12-21`)

Chạy đối đầu trực tiếp trên **`4.536` điểm GPS thật** trên `DEMO` (`android-samsung`: `2.584` điểm / `47` geohash-8; `android-59779e8b`: `1.952` điểm / `36` geohash-8 → tổng **`72` ô `geohash-8` duy nhất**). Hai DB cùng xuất phát từ `13` bản ghi `geocode_cache` giống hệt nhau sau lệnh `--migrate pg-to-mongo` (`~44 ms`) và **xóa sạch Redis L1 (`geo:addr:*`) trước mỗi lượt đo**.

| Bài kiểm tra | PostgreSQL + PostGIS | MongoDB 7 (`2dsphere`) | Nhận xét |
| :--- | ---: | ---: | :--- |
| Chất lượng địa chỉ (72 ô thật) | 30 hit / 42 Nominatim | 30 hit / 42 Nominatim | **Khớp 72/72 (100%)** |
| Truy vấn không gian L2b 20m (25 điểm dịch ~13m) | 21/25 hit · avg **13,62 ms** (p95: 13,97 ms) | 21/25 hit · avg **14,31 ms** (p95: 16,12 ms) | **Khớp 21/21 (100%)**; PostGIS nhanh hơn ~5% |
| Batch lookup L2a exact (72 geohash, 10 lượt) | avg **24,41 ms** (p95: 28,60 ms) | avg **21,72 ms** (p95: 23,14 ms) | MongoDB nhanh hơn ~11% |
| Tải lịch sử `android-samsung` (2.584 điểm, 10 lượt) | avg **43,09 ms** (p95: 47,27 ms) | avg **42,43 ms** (p95: 44,79 ms) | Ngang nhau (~42–43 ms) |
| Tải lịch sử `android-59779e8b` (1.952 điểm, 10 lượt) | avg **34,32 ms** (p95: 38,15 ms) | avg **33,87 ms** (p95: 34,48 ms) | Ngang nhau (~34 ms) |
| `GET /api/v1/devices` (20 lượt) | avg **3,20 ms** (p95: 4,04 ms) | avg **3,29 ms** (p95: 3,59 ms) | Ngang nhau (~3 ms) |
| Cold resolve 72 ô (gồm 42 call Nominatim) | 964,08 ms | 947,82 ms | Thời gian chủ yếu ở L3 (~22 ms/điểm) |
| RAM container (`docker stats` lúc test) | **26,4 MiB** | **75,4 MiB** *(tăng ~169,5 MiB khi cache nóng)* | PostgreSQL nhẹ RAM hơn ~2,8×–6× |
| Dung lượng cache (55 bản ghi + index) | 88 KB (DB 15 MB) | 148 KB (DB 60 KB) | Cả hai đều rất gọn |

> **Sở cứ chọn giải pháp (ADR-04)**: Độ trễ và độ chính xác địa chỉ giữa 2 DB gần như tương đương (0 sai khác text vì dùng chung L3 Nominatim; sai số cầu vs ellipsoid WGS84 ở bán kính 20m không làm lệch ô nào). **MongoDB 7** được chọn mặc định vì có **TTL index tự dọn `expires_at`** và dễ shard ngang khi scale >1M user; **PostgreSQL/PostGIS** vẫn được giữ nguyên qua `MetadataRepository` + `--migrate` cho trường hợp ưu tiên tiết kiệm RAM hoặc cần phân tích GIS đa giác (geofence).

### 5.3. Benchmark Search & Geocoding: `IMPORT_STYLE=full` — Photon `1.3.0` vs Nominatim `5.3` (`2026-12-24`)

Sau khi chuyển `lt_nominatim` sang **`IMPORT_STYLE=full`** (`2.273.235` dòng, `439.186` đối tượng có tên — tăng `+166.894` POI so với `address`) và export lại **Photon `1.3.0`** (**OpenSearch `3.8.0`**, Java `21`, **`480.160`** tài liệu VN, `vi,en`, **`186 MB`**):

**A. Tìm kiếm xuôi (Forward Search — đầy đủ cả địa chỉ lẫn POI)**

| Từ khóa | Nominatim `5.3` (`full`, `127.0.0.1:8080`) | Photon `1.3.0` (`full`, `127.0.0.1:2322`) | Đánh giá |
| :--- | :--- | :--- | :--- |
| **`Landmark 72`** *(POI)* | `608,4 ms` · *PetroVietnam Landmark (TP.HCM)* | **`69,8 ms`** · *Tòa nhà Landmark 72 - đường Phạm Hùng* | **Photon đúng & nhanh hơn 8,7×** |
| **`Ho Guom`** *(không dấu)* | **`21,4 ms`** · *Hồ Hoàn Kiếm, P. Hoàn Kiếm, Hà Nội* | **`33,8 ms`** · *Hồ Hoàn Kiếm, Hoàn Kiếm, Hà Nội* | **Cả 2 đều đúng** |
| **`Hồ Hoàn Kiếm`** | **`26,5 ms`** · *Hồ Hoàn Kiếm, P. Hoàn Kiếm, Hà Nội* | **`41,4 ms`** · *Hồ Hoàn Kiếm, Hoàn Kiếm, Hà Nội* | **Cả 2 đều đúng** |
| **`Bệnh viện Bạch Mai`** | **`37,8 ms`** · *78, Đường Giải Phóng, Hà Nội* | **`40,3 ms`** · *78, Đường Giải Phóng, Hà Nội* | **Cả 2 đều đúng** |
| **`Đại học Bách Khoa Hà Nội`** | **`32,4 ms`** · *1, Đường Đại Cồ Việt, Hà Nội* | **`37,2 ms`** · *1, Đường Đại Cồ Việt, Hà Nội* | **Cả 2 đều đúng** |
| **`Khuat Duy Tien`** *(không dấu)* | `31,1 ms` · *Xã Chư Sê, Gia Lai* | **`32,0 ms`** · *Đường Khuất Duy Tiến, Yên Hoà, Hà Nội* | **Photon đúng vùng Hà Nội** |
| **`Tran Duy Hung`** *(không dấu)* | `35,6 ms` · *Thủy Dương, Huế* | **`30,2 ms`** · *Đường Trần Duy Hưng, Yên Hoà, Hà Nội* | **Photon đúng vùng Hà Nội** |
| **`Phạm Hù`** *(prefix)* | `72,1 ms` | **`26,1 ms`** | **Photon nhanh hơn 2,8×** |

**B. Tra ngược (Reverse Geocode — tọa độ GPS thật)**

| Điểm tọa độ | Nominatim `5.3` (`full`) | Photon `1.3.0` (`full`) |
| :--- | :--- | :--- |
| **Landmark72** `(21.016982, 105.784186)` | **`40,5 ms`** · *Cadilas Landmark72 Royal Residence, E6, Đường Phạm Hùng, TDP 9, P. Yên Hòa, Hà Nội* | `98,4 ms` · *Cadilas Landmark72 Royal Residence, E6, Đường Phạm Hùng, TDP 9, Yên Hoà, Hà Nội* |
| **Ngõ 137 Khuất Duy Tiến** | **`30,3 ms`** · *143, Ngõ 137 Đường Khuất Duy Tiến, P. Đại Mỗ, Hà Nội, 12010* | `22,8 ms` · *143, Khuất Duy Tiến, Đại Mỗ, Hà Nội* |
| **Hồ Gươm** `(21.028511, 105.854165)` | **`51,1 ms`** · *UBND TP Hà Nội, 79, Phố Đinh Tiên Hoàng, TDP Tràng Tiền, P. Hoàn Kiếm, Hà Nội* | `21,4 ms` · *HĐND TP Hà Nội, 17, Phố Trần Nguyên Hãn, TDP Lý Thái Tổ 2, Hoàn Kiếm, Hà Nội* |

**C. Tài nguyên thực tế (`DEMO`, chế độ `IMPORT_STYLE=full`)**

| Container | RAM lúc đo | Dung lượng đĩa | So với bản `address`-only |
| :--- | ---: | ---: | :--- |
| **`lt_photon` (`1.3.0`, OpenSearch 3.8)** | **`516,7 MiB`** | **`186 MB`** | `+74 MB` đĩa (`112 → 186 MB`), vẫn nhỏ hơn ES 5.6 cũ (`252 MB`) |
| **`lt_nominatim` (`5.3`, PG 16)** | `5,21 GiB` *(gồm page cache sau import)* | **`9,6 GB`** | `+0,5 GB` đĩa (`9,1 → 9,6 GB`) |
| **`lt_server` (`Rust Axum`)** | **`46,2 MiB`** | — | — |

> **Sở cứ chọn giải pháp (ADR-07)**: Chuyển `lt_nominatim` sang **`IMPORT_STYLE=full`** + **Photon `1.3.0`** chỉ tăng thêm tổng cộng `~0,6 GB` ổ đĩa nhưng giải quyết triệt để thiếu hụt POI trên cả 2 engine (bắt được *Landmark 72*, *Hồ Hoàn Kiếm*, bệnh viện, trường học, đồng thời giữ chuẩn địa giới 2 cấp mới `12/2026`). *Cải tiến tiếp theo nếu cần*: truyền tọa độ tâm bản đồ (`lat`/`lon` bias) cho các truy vấn đường trùng tên nhiều tỉnh như *Đường Phạm Hùng*.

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

1. **Giai đoạn 1 (< 50k user — Hiện tại)**: 1 node Docker Compose (`RUN_MODE=all`) chạy trọn gói 6 container chính (`lt_server`, `lt_kafka`, `lt_clickhouse`, `lt_mongodb`, `lt_redis`, `lt_nominatim`) + tùy chọn `lt_photon` (`--profile photon`, ~454 MiB RAM, 252 MB đĩa) cho tìm kiếm địa điểm tốc độ cao.
2. **Giai đoạn 2 (50k – 400k user)**: Tách `lt_server` thành cụm `ingest` (sau LB) + `worker` (tăng Kafka lên 12–24 partitions); tách riêng ClickHouse NVMe; bật Redis Sentinel & MongoDB Replica Set.
3. **Giai đoạn 3 (> 1 triệu user)**: Kafka 3 brokers (`RF=3`, 24–48 partitions); ClickHouse Sharded + Replicated + S3 Tiered Storage; scale thêm replica Nominatim/Photon; cân nhắc tách riêng deployment `admin-read` khỏi `device-ingest` nếu lượng Admin lớn.
