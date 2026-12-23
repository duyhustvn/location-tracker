# Báo cáo thống kê hiệu quả Cache địa chỉ & Độ lệch GPS (DEMO)

- **Thời điểm đo mới nhất**: `2026-12-23 10:19 (UTC+7)` *(cập nhật từ bản đo `2026-12-17`)*
- **Nguồn dữ liệu**: Server `DEMO` (`79.137.64.34:8443`, `METADATA_DB_BACKEND=mongodb`, `GEOCODER_PROVIDER=nominatim` self-host) — truy vấn trực tiếp qua Admin HTTPS API (`/api/v1/devices`, `/api/v1/locations`, `/api/v1/geocode/resolve`)
- **Tổng mẫu đo**: **`5.260` điểm GPS thực tế** từ **`2` thiết bị Android** (`android-59779e8b` và `android-samsung`)

---

## Phần 1: Thống kê hiệu quả Cache địa chỉ đa tầng (2 thiết bị)

### 1.1. Tổng quan theo từng thiết bị (trước & sau khi convert hết điểm thiếu)

| Thiết bị | Khoảng thời gian | Tổng điểm GPS | Ô Geohash-8 duy nhất | Đã cache (Trước) | Chưa cache (Trước) | Đã cache (Sau) | Địa chỉ text khác nhau |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| **`android-59779e8b`** *(đang live)* | `19/12/2026` → `23/12/2026` | **2.677** | **48** | 2.666 *(99,59%)* | 11 *(10 ô)* | **2.677 *(100%)*** | **29** |
| **`android-samsung`** | `09/12/2026` → `11/12/2026` | **2.583** | **47** | 2.583 *(100%)* | 0 | **2.583 *(100%)*** | **27** |
| **Tổng gộp (sau khử trùng lặp)** | `09/12/2026` → `23/12/2026` | **5.260** | **84** | **5.249 *(99,79%)*** | **11 *(9 ô)* ** | **5.260 *(100%)*** | **46** |

> *Ghi chú kỹ thuật*: `android-59779e8b` có `10` ô chưa cache lúc quét đầu, nhưng `1` ô được **L2b spatial radius `20m`** cứu và warm lên Redis L1 ngay khi quét thiết bị thứ 2 (`android-samsung`) → thực tế chỉ còn **`9` ô** cần gọi `POST /api/v1/geocode/resolve`. Toàn bộ **`9/9` ô** đã chuyển đổi thành công sang địa chỉ text (`0` lỗi, `0` kết quả rỗng), `daily_geocode_used` tăng từ `0 → 9`.

### 1.2. Tổng hợp số điểm phải gọi API Nominatim & Mức tiết kiệm

| Phương án xử lý | Số lượt gọi Nominatim | Chi phí quy đổi Google (`$5 / 1.000 req`) | Chi phí Nominatim self-host | Mức giảm gọi API |
| :--- | ---: | ---: | ---: | ---: |
| Gọi trực tiếp cho mọi điểm GPS | **5.273** | `$26.37` | `$0.00` | `0%` |
| Chỉ gom theo ô **Geohash-8** (`~38m × 19m`) | **84** | `$0.42` | `$0.00` | **98,41%** |
| **Hệ thống thực tế (Geohash-8 + L2b 20m + Redis L1)** | **`64`** *(xác nhận từ MongoDB)* | **`$0.32`** | **`$0.00`** | **98,79%** |

> *Đã xác nhận trực tiếp trên `DEMO` (SSH đã mở lại)*:
> - ClickHouse: **`5.273`** điểm GPS, **`84`** ô `geohash-8` duy nhất (riêng gom theo `geohash-8` giảm **98,41%**).
> - MongoDB (`db.geocode_cache.countDocuments()`): đúng **`64`** bản ghi gốc (`provider: nominatim`) — tức **64 lần thực sự gọi API Nominatim**, còn **20 ô (`23,8%`)** được **L2b bán kính `20m`** cứu từ ô hàng xóm.
> - Redis L1 (`geo:addr:*`): **`96`** keys (gồm đủ `84` ô thật + `12` ô tọa độ dịch chuyển từ đợt benchmark ngày `21/12`).
>
> **Điểm nổi bật về tái sử dụng cache**:
> - Trước khi chạy convert, **`5.249 / 5.260` điểm GPS (`99,79%`)** đã có sẵn địa chỉ text từ cache.
> - Khi ép convert 100% toàn bộ **84 ô geohash-8** (kể cả các ô lướt qua ngoài đường chỉ có 1 điểm), số ô **lướt qua ngoài đường mới** tăng thêm (`12` ô → `9` gọi API + `3` hit L2b `20m`).
> - Nếu giữ chế độ **Lazy On-Demand** (chỉ tra khi Admin bấm xem điểm/điểm dừng), số lần gọi API ở đời thực còn thấp hơn nhiều (như bản đo `2026-12-17`: `2.584` điểm chỉ cần gọi **4 lần**, đạt độ phủ **98,07%** — tiết kiệm **99,85%**).

### 1.3. Top 15 ô Geohash-8 tập trung nhiều điểm nhất (gộp 2 thiết bị)

| # | Ô Geohash-8 | Số điểm GPS | Tỉ lệ | Địa chỉ text (Nominatim) |
| :---: | :--- | ---: | ---: | :--- |
| 1 | `w7eprkzm` | **1.919** | 36,48% | Ngõ 67B Lương Thế Vinh, Phùng Khoang, Phường Đại Mỗ, Hà Nội, 12010 |
| 2 | `w7epx4jb` | **1.167** | 22,19% | Cadilas Landmark72 Royal Residence, E6, Đường Phạm Hùng, TDP 9, P. Yên Hòa |
| 3 | `w7eprkzq` | **1.138** | 21,63% | Ngõ 67B Lương Thế Vinh, Phùng Khoang, Phường Đại Mỗ, Hà Nội, 12010 |
| 4 | `w7epx4j8` | **434** | 8,25% | Cadilas Landmark72 Royal Residence, E6, Đường Phạm Hùng, TDP 9, P. Yên Hòa |
| 5 | `w7epx4jc` | **248** | 4,71% | Cadilas Landmark72 Royal Residence, E6, Đường Phạm Hùng, TDP 9, P. Yên Hòa |
| 6 | `w7epx4j9` | **77** | 1,46% | Tổ dân phố 9, Phường Yên Hòa, Hà Nội, 11312 |
| 7 | `w7epx4jf` | **45** | 0,86% | Tổ dân phố 9, Phường Yên Hòa, Hà Nội, 11312 |
| 8 | `w7eprkzj` | **40** | 0,76% | Ngõ 67B Lương Thế Vinh, Phùng Khoang, Phường Đại Mỗ, Hà Nội, 12010 |
| 9 | `w7eprkzn` | **21** | 0,40% | Ngõ 67B Lương Thế Vinh, Phùng Khoang, Phường Đại Mỗ, Hà Nội, 12010 |
| 10 | `w7epx4jd` | **20** | 0,38% | Tổ dân phố 9, Phường Yên Hòa, Hà Nội, 11312 |
| 11 | `w7eprt3h` | **15** | 0,29% | Phố Nguyễn Quý Đức, TDP 43, Phường Thanh Xuân, Hà Nội, 11417 |
| 12 | `w7epx4ju` | **11** | 0,21% | Tổ dân phố 9, Phường Yên Hòa, Hà Nội, 11312 |
| 13 | `w7eprt2x` | **11** | 0,21% | Phố Nguyễn Quý Đức, TDP 51, Phường Thanh Xuân, Hà Nội, 11417 |
| 14 | `w7epx4jg` | **9** | 0,17% | Tổ dân phố 9, Phường Yên Hòa, Hà Nội, 11312 |
| 15 | `w7epx1vx` | **9** | 0,17% | Cadilas Landmark72 Royal Residence, E6, Đường Phạm Hùng, TDP 9, P. Yên Hòa |

> Chỉ riêng **top 5 ô** đã chiếm **`4.906 / 5.260` điểm (`93,27%`)** — cho thấy dữ liệu GPS thực tế tập trung cực mạnh ở vài cụm đứng yên (nhà & văn phòng).

### 1.4. So sánh với bản đo ban đầu (`2026-12-17`)

| Chỉ số | Bản đo `2026-12-17` (1 thiết bị) | Bản đo `2026-12-23` (2 thiết bị, full convert) |
| :--- | ---: | ---: |
| Số thiết bị | 1 (`SM_S711B`) | **2** (`android-59779e8b`, `android-samsung`) |
| Tổng điểm GPS | 2.584 | **5.260** *(+103,6%)* |
| Số ô Geohash-8 duy nhất | 47 | **84** *(+78,7%)* |
| Tỉ lệ điểm có địa chỉ text | 98,07% (`2.534/2.584`, Lazy) | **100%** (`5.260/5.260`, đã convert hết) |
| Số lượt gọi API L3 | 4 *(chỉ Lazy các cụm lớn)* | **~64*** *(phủ kín cả 84 ô)* |
| Địa chỉ text duy nhất | — | **46 địa chỉ** |

---

## Phần 2: Thống kê độ lệch GPS khi thiết bị đứng yên (cập nhật `5.157` điểm)

Điều kiện lọc mẫu đứng yên: `speed <= 0.5 m/s` trên các cụm `geohash[0:6]` có `>= 50` điểm. Tâm mỗi cụm được tính bằng **trung vị (`median`)** để tránh bị kéo lệch bởi spike.

| Cụm vị trí | Số điểm đứng yên | Lệch TB | p50 (Trung vị) | p90 | **p95** | p99 | Lệch max (Spike) | Accuracy máy báo (TB / p95) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :---: |
| **Cụm 1 (`w7eprk`)** *(Lương Thế Vinh — thoáng)* | **3.120** | **2,59 m** | 2,41 m | 3,98 m | **4,71 m** | 7,64 m | 90,86 m | 15,17 m / 18,64 m |
| **Cụm 2 (`w7epx4`)** *(Landmark72 — tòa nhà)* | **2.037** | **8,85 m** | 6,24 m | 15,49 m | **24,84 m** | 67,66 m | 134,18 m | 22,37 m / 31,80 m |

---

## Phần 3: Khuyến nghị tinh chỉnh từ dữ liệu thực tế

1. **Bán kính tìm lân cận L2b (`GEOCODE_RADIUS_METERS`)**:
   - Với mẫu mới ở cụm tòa nhà cao tầng `w7epx4`, **p95 độ lệch đã tăng từ `15,31m` lên `24,84m`**.
   - Khuyến nghị nâng `GEOCODE_RADIUS_METERS` từ `20m` lên **`25–30m`** để bắt trọn p95 trong nhà (đỡ sinh thêm ô gọi API không cần thiết).
2. **Lọc nhiễu đột biến (GPS Spike `90m – 134m`)**:
   - Bỏ qua hoặc gắn cờ các điểm có `accuracy > 50m` khi vẽ đường lộ trình để hạn chế tia nhảy vọt.
3. **Tối ưu quy mô >1 triệu user (Stationary Deadband)**:
   - Khi thiết bị đứng yên, **`93,27%`** tổng dữ liệu chỉ nằm gọn trong 5 ô geohash-8. Áp dụng **adaptive heartbeat** (đứng yên gửi 5–10 phút/lần thay vì 1 phút/lần) sẽ giảm **60–80%** dung lượng ClickHouse và tiết kiệm pin đáng kể.

---

## Phần 4: Lệnh kiểm tra lại trực tiếp trên server (khi SSH mở)

```bash
# ClickHouse: tổng điểm vs số ô Geohash-8 duy nhất
sudo docker exec lt_clickhouse clickhouse-client --query "
  SELECT device_id, count() AS total_points, uniqExact(geohash) AS unique_geohash8,
         round((1 - uniqExact(geohash) / greatest(count(), 1)) * 100, 2) AS dedup_saving_pct
  FROM location_tracker.locations
  GROUP BY device_id
"

# MongoDB: số bản ghi geocode_cache gốc (L2)
sudo docker exec lt_mongodb mongosh --quiet mongodb://127.0.0.1:27017/location_tracker --eval "
  print('devices:', db.devices.countDocuments());
  print('geocode_cache:', db.geocode_cache.countDocuments());
"

# Redis: số key L1 đang hoạt động & quota hôm nay
sudo docker exec lt_redis redis-cli --scan --pattern 'geo:addr:*' | wc -l
```
