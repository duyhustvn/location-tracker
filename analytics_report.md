# Báo cáo thống kê hiệu quả Cache địa chỉ & Độ lệch GPS (DEMO)

- **Thời điểm đo**: `2026-12-17 14:00 (UTC+7)`
- **Nguồn dữ liệu**: Server `DEMO` (`79.137.64.34`) — ClickHouse (`location_tracker.locations`), PostgreSQL/PostGIS (`geocode_cache`), Redis L1 (`geo:addr:*`)
- **Tổng mẫu đo**: `2.584` điểm GPS thực tế từ `1` thiết bị Android (`SM_S711B`)

---

## Phần 1: Thống kê hiệu quả Cache địa chỉ đa tầng

### 1.1. Tổng quan chỉ số
| Chỉ số | Giá trị đo được | Ghi chú |
| :--- | :---: | :--- |
| **Tổng điểm GPS lưu trong ClickHouse** | **2.584 điểm** | Dữ liệu thu thập liên tục từ thiết bị |
| **Số ô Geohash-8 duy nhất (~38m × 19m)** | **47 ô** | Riêng gom theo Geohash-8 cắt giảm **98,18%** trùng lặp |
| **Số lần thực sự gọi API ngoài (Postgres `geocode_cache`)** | **4 lần** | `provider = nominatim`, `0` ô rỗng (`is_empty`) |
| **Số ô Geohash-8 đang có sẵn trong Redis L1 (`geo:addr:*`)** | **13 ô** | Gồm **4 ô gốc** + **9 ô hàng xóm** do PostGIS L2b cứu |
| **Số điểm GPS được Redis L1 phủ trực tiếp** | **2.534 / 2.584 điểm** | Tỉ lệ phủ Redis L1 đạt **98,07%** |
| **Số điểm chưa tra địa chỉ (lướt qua ngoài đường)** | **50 điểm** | Chiếm **1,93%** (chưa được Admin click/tra do dùng Lazy On-Demand) |

### 1.2. So sánh chi phí ước tính (quy đổi theo giá Google Geocoding API: `$5 / 1.000 req`)
| Phương án | Số lượt gọi API | Chi phí ước tính | Mức tiết kiệm |
| :--- | ---: | ---: | ---: |
| Gọi trực tiếp cho mọi điểm GPS | 2.584 | `$12.92` | 0% |
| Gom Geohash-8 (Eager, không có PostGIS 20m & Lazy) | 47 | `$0.235` | 98,18% |
| **Hệ thống thực tế (Lazy + Geohash-8 + PostGIS 20m + Redis L1)** | **4** | **`$0.02`** | **99,85%** |

### 1.3. Phân bổ điểm theo ô Geohash-8 & Vai trò của PostGIS L2b → Redis L1
| Ô Geohash-8 | Số điểm GPS | Tỉ lệ | Nằm trong Postgres (L2 gốc) | Nằm trong Redis (L1) | Nguồn tạo cache |
| :--- | ---: | ---: | :---: | :---: | :--- |
| `w7epx4jb` | **1.166** | 45,12% | — | ✅ | PostGIS L2b cứu từ `w7epx4j8` (1 lần đầu) → gắn alias lên L1 |
| `w7eprkzm` | **446** | 17,26% | ✅ | ✅ | Gọi API gốc (1 lần) |
| `w7epx4j8` | **432** | 16,72% | ✅ | ✅ | Gọi API gốc (1 lần) |
| `w7epx4jc` | **223** | 8,63% | — | ✅ | PostGIS L2b cứu từ `w7epx4j8` (1 lần đầu) → gắn alias lên L1 |
| `w7eprkzq` | **163** | 6,31% | — | ✅ | PostGIS L2b cứu từ `w7eprkzm` (1 lần đầu) → gắn alias lên L1 |
| `w7epx4j9` | **66** | 2,55% | — | ✅ | PostGIS L2b cứu từ `w7epx4j8` (1 lần đầu) → gắn alias lên L1 |
| *7 ô khác trong L1* | *38* | 1,47% | 2 ô (`w7eprt35`, `w7epx1v5`) | ✅ | 2 ô gốc + 5 ô alias từ PostGIS L2b |
| *34 ô ngoài đường* | *50* | 1,93% | — | — | Chưa cần tra (Lazy On-Demand) |

**Nhận xét kiến trúc**:
- Nếu chỉ dựa vào **4 ô gốc** (không có lớp PostGIS L2b 20m), độ phủ chỉ đạt **34,40%** (`889` điểm).
- Nhờ **PostGIS L2b (`ST_DWithin 20m`)** cứu đúng **1 lần đầu** cho 9 ô hàng xóm lệch biên rồi **gắn alias thẳng lên Redis L1**, độ phủ của **Redis L1 nhảy vọt lên `98,07%` (`2.534` điểm)** với tốc độ tra `~0.3ms` (`MGET`) mà không phải gọi thêm API hay quét lại PostGIS!

### 1.4. Tóm tắt 3 tầng Cache địa chỉ đang chạy
1. **L1 — Redis RAM (`~0.3ms`)**: Key `geo:addr:<geohash_8>`, Value JSON địa chỉ, TTL 7–30 ngày (hoặc 24h với Negative Cache `is_empty=true`), chính sách `allkeys-lru`.
2. **L2a — PostgreSQL Exact PK (`~1–2ms`)**: Bảng `geocode_cache` với `PRIMARY KEY (geohash)`. Lưu bền vững trên đĩa phòng trường hợp Redis restart/evict; khi hit sẽ warm lại L1.
3. **L2b — PostGIS Spatial Radius (`~2–3ms`)**: Index `GiST` trên cột `geom (Point, 4326)`, tìm ô đã cache trong bán kính `GEOCODE_RADIUS_METERS` (mặc định `20m`) để chữa lỗi lệch biên Geohash; khi hit sẽ gắn alias cho ô mới lên L1 Redis.
4. **L3 — External Provider (Google / Nominatim)**: Chỉ gọi khi cả L1/L2a/L2b đều miss, đi qua khóa Singleflight `geo:lock:<geohash>` (`SET NX EX 10`), giới hạn tốc độ (RPS) và trần ngày `geo:quota:YYYY-MM-DD`.

---

## Phần 2: Thống kê độ lệch GPS khi thiết bị đứng yên

Điều kiện lọc mẫu đứng yên: `speed <= 0.5 m/s` trên các cụm có `>= 50` điểm (`2.527` điểm hợp lệ). Tâm mỗi cụm được tính bằng **trung vị (`medianExact`)** của tọa độ để tránh bị kéo lệch bởi spike.

### 2.1. Độ lệch thực tế so với tâm vị trí (mét)
| Cụm vị trí | Số điểm đứng yên | Lệch TB | p50 (Trung vị) | p90 | **p95** | p99 | Lệch max (Spike) | Accuracy máy báo (TB / p95) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **Cụm 1 (`w7epx4`)** *(trong nhà/tòa nhà)* | 1.909 | **7,11 m** | 5,84 m | 12,06 m | **15,31 m** | 27,58 m | 134,41 m | 21,85 m / 31,07 m |
| **Cụm 2 (`w7eprk`)** *(tín hiệu thoáng)* | 618 | **1,85 m** | 1,29 m | 2,96 m | **3,52 m** | 9,46 m | 90,67 m | 13,46 m / 15,39 m |

### 2.2. Độ nhảy giữa 2 lần gửi liên tiếp khi đứng yên (≤ 5 phút/nhịp)
| Cụm vị trí | Số cặp liên tiếp | Nhảy TB | p50 | **p95** | Nhảy max (Spike) |
| :--- | ---: | ---: | ---: | ---: | ---: |
| **Cụm 1 (`w7epx4`)** | 1.902 | **8,00 m** | 6,18 m | **19,68 m** | 140,65 m |
| **Cụm 2 (`w7eprk`)** | 616 | **1,88 m** | 1,40 m | **3,93 m** | 91,35 m |

---

## Phần 3: Khuyến nghị tinh chỉnh từ dữ liệu thực tế

1. **Bán kính PostGIS (`GEOCODE_RADIUS_METERS`)**:
   - Giá trị mặc định **`20m`** hiện khớp rất sát **p95 (`15,31m – 19,68m`)**.
   - Có thể tăng lên **`30m`** trong `server/.env` nếu muốn bắt luôn mức **p99 (`27,58m`)** trong nhà mà vẫn giữ đúng địa chỉ tòa nhà/đoạn đường.
2. **Lọc nhiễu đột biến (GPS Spike `90m – 134m`)**:
   - Do thiết bị trong nhà đôi lúc rớt GPS vệ tinh sang định vị Wi-Fi/BTS. Nên cân nhắc bỏ qua hoặc gắn cờ các điểm có `accuracy > 50m` khi vẽ đường lộ trình để bản đồ không có tia nhảy vọt.
3. **Tối ưu cho quy mô >1 triệu user (Stationary Deadband)**:
   - Khi thiết bị đứng yên trong nhà, 95% điểm chỉ dao động trong `3–15m`. Áp dụng cơ chế **adaptive heartbeat** (đứng yên `< 10m` gửi thưa hơn,VD 5–10 phút/lần; di chuyển gửi dày theo interval) sẽ giảm thêm **60–80%** dung lượng ClickHouse và tiết kiệm đáng kể pin điện thoại.

---

## Phần 4: Lệnh chạy lại thống kê bất kỳ lúc nào trên server

### 1. Đo độ nén Geohash-8 & độ phủ Redis L1
```bash
# ClickHouse: tổng điểm vs số ô Geohash-8 duy nhất
sudo docker exec lt_clickhouse clickhouse-client --query "
  SELECT count() AS total_points, uniqExact(geohash) AS unique_geohash8,
         round((1 - uniqExact(geohash) / greatest(count(), 1)) * 100, 2) AS dedup_saving_pct
  FROM location_tracker.locations
"

# Postgres: số bản ghi geocode_cache gốc (L2)
sudo docker exec lt_postgres psql -U tracker -d location_tracker -c "
  SELECT provider, count(*) AS cached_cells FROM geocode_cache GROUP BY provider;
"

# Redis: số key L1 đang hoạt động
sudo docker exec lt_redis redis-cli --scan --pattern 'geo:addr:*' | wc -l
```

### 2. Đo độ lệch GPS đứng yên (ClickHouse)
```bash
sudo docker exec lt_clickhouse clickhouse-client --format=PrettyCompact --query "
WITH clusters AS (
    SELECT substring(toString(geohash), 1, 6) AS cluster6, latitude, longitude, accuracy
    FROM location_tracker.locations
    WHERE speed <= 0.5
),
centroids AS (
    SELECT cluster6, count() AS pts, medianExact(latitude) AS c_lat, medianExact(longitude) AS c_lng
    FROM clusters GROUP BY cluster6 HAVING pts >= 50
)
SELECT
    c.cluster6 AS cluster,
    count() AS stationary_pts,
    round(avg(geoDistance(c.longitude, c.latitude, ct.c_lng, ct.c_lat)), 2) AS avg_drift_m,
    round(quantile(0.50)(geoDistance(c.longitude, c.latitude, ct.c_lng, ct.c_lat)), 2) AS p50_m,
    round(quantile(0.95)(geoDistance(c.longitude, c.latitude, ct.c_lng, ct.c_lat)), 2) AS p95_m,
    round(quantile(0.99)(geoDistance(c.longitude, c.latitude, ct.c_lng, ct.c_lat)), 2) AS p99_m,
    round(max(geoDistance(c.longitude, c.latitude, ct.c_lng, ct.c_lat)), 2) AS max_drift_m
FROM clusters c JOIN centroids ct ON c.cluster6 = ct.cluster6
GROUP BY c.cluster6 ORDER BY stationary_pts DESC
"
```
