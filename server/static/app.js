(() => {
  const LS_MAPS_KEY = "lt_google_maps_api_key";

  const state = {
    config: null,
    devices: [],
    selectedDeviceId: null,
    points: [],
    stayPoints: [],
    map: null,
    mapsLoaded: false,
    infoWindow: null,
    polyline: null,
    markers: [],
    stayMarkers: [],
    replayMarker: null,
    replayTimer: null,
    replayIndex: 0,
    autoRefreshTimer: null,
    selectedRowIdx: -1,
  };

  // DOM helpers
  const $ = (id) => document.getElementById(id);

  function setToast(msg) {
    $("status-toast").textContent = msg || "";
  }

  function toLocalInputValue(date) {
    const pad = (n) => String(n).padStart(2, "0");
    return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
  }

  function applyPresetHours(hours) {
    const to = new Date();
    const from = new Date(to.getTime() - hours * 3600 * 1000);
    $("filter-from").value = toLocalInputValue(from);
    $("filter-to").value = toLocalInputValue(to);
  }

  function fmtTime(iso) {
    if (!iso) return "—";
    try {
      return new Date(iso).toLocaleString("vi-VN", {
        hour12: false,
        year: "numeric",
        month: "2-digit",
        day: "2-digit",
        hour: "2-digit",
        minute: "2-digit",
        second: "2-digit",
      });
    } catch {
      return iso;
    }
  }

  function haversineMeters(lat1, lng1, lat2, lng2) {
    const R = 6371000;
    const toRad = (d) => (d * Math.PI) / 180;
    const dLat = toRad(lat2 - lat1);
    const dLng = toRad(lng2 - lng1);
    const a =
      Math.sin(dLat / 2) ** 2 +
      Math.cos(toRad(lat1)) * Math.cos(toRad(lat2)) * Math.sin(dLng / 2) ** 2;
    return 2 * R * Math.atan2(Math.sqrt(a), Math.sqrt(1 - a));
  }

  function escapeHtml(s) {
    return String(s ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  async function apiFetch(path, options = {}) {
    const resp = await fetch(path, {
      credentials: "same-origin",
      headers: { "Content-Type": "application/json", ...(options.headers || {}) },
      ...options,
    });
    if (resp.status === 401) {
      showLogin(true);
      throw new Error("Unauthorized");
    }
    const data = await resp.json().catch(() => ({}));
    if (!resp.ok) {
      throw new Error(data.error || `HTTP ${resp.status}`);
    }
    return data;
  }

  function showLogin(show) {
    $("login-overlay").classList.toggle("hidden", !show);
  }

  function updateQuotaBadge(used, limit, provider) {
    const prov = provider || state.config?.geocoder_provider || "";
    $("quota-badge").textContent = `Geocode (${prov}): ${used ?? 0} / ${limit ?? 0}`;
  }

  // === Google Maps Loader ===
  function getEffectiveMapsKey() {
    const serverKey = state.config?.google_maps_api_key || "";
    const localKey = localStorage.getItem(LS_MAPS_KEY) || "";
    return serverKey || localKey;
  }

  function ensureGoogleMapsLoaded() {
    const key = getEffectiveMapsKey();
    if (!key) {
      $("map-placeholder").classList.remove("hidden");
      return;
    }
    $("map-placeholder").classList.add("hidden");

    if (state.mapsLoaded && state.map) return;

    if (window.google && window.google.maps) {
      initMap();
      return;
    }

    const existing = document.getElementById("gmaps-script");
    if (existing) existing.remove();

    window.__onGoogleMapsReady = () => initMap();
    const script = document.createElement("script");
    script.id = "gmaps-script";
    script.src = `https://maps.googleapis.com/maps/api/js?key=${encodeURIComponent(key)}&callback=__onGoogleMapsReady&loading=async`;
    script.async = true;
    script.defer = true;
    script.onerror = () => {
      setToast("Không tải được Google Maps JS API. Kiểm tra lại API Key!");
      $("map-placeholder").classList.remove("hidden");
    };
    document.head.appendChild(script);
  }

  function initMap() {
    if (state.map) return;
    state.mapsLoaded = true;
    state.map = new google.maps.Map($("map"), {
      center: { lat: 21.028511, lng: 105.854165 }, // Default Hanoi, VN
      zoom: 12,
      mapTypeControl: true,
      streetViewControl: false,
      fullscreenControl: true,
    });
    state.infoWindow = new google.maps.InfoWindow();
    if (state.points.length > 0) {
      renderMapTrack();
    }
  }

  // === Devices ===
  async function loadDevices() {
    try {
      const q = $("device-search").value.trim();
      const params = new URLSearchParams({ limit: "200" });
      if (q) params.set("search", q);
      const data = await apiFetch(`/api/v1/devices?${params.toString()}`);
      state.devices = data.devices || [];
      renderDeviceList();
    } catch (err) {
      if (err.message !== "Unauthorized") {
        setToast(`Lỗi tải thiết bị: ${err.message}`);
      }
    }
  }

  function renderDeviceList() {
    const el = $("device-list");
    $("device-count").textContent = String(state.devices.length);

    if (state.devices.length === 0) {
      el.innerHTML = `<div class="empty-state">Chưa có thiết bị nào gửi dữ liệu lên server.</div>`;
      return;
    }

    el.innerHTML = state.devices
      .map((d) => {
        const active = d.id === state.selectedDeviceId ? "active" : "";
        const title = escapeHtml(d.name || d.id);
        const battery = d.battery_level != null && d.battery_level >= 0 ? `🔋 ${d.battery_level}%` : "";
        const speed = d.speed != null ? `⚡ ${(d.speed * 3.6).toFixed(1)} km/h` : "";
        const coords =
          d.last_latitude != null && d.last_longitude != null
            ? `${d.last_latitude.toFixed(5)}, ${d.last_longitude.toFixed(5)}`
            : "Chưa có tọa độ";
        return `
          <div class="device-item ${active}" data-id="${escapeHtml(d.id)}">
            <div class="device-item-top">
              <span class="device-name">${title}</span>
              <span class="device-id">${escapeHtml(d.id)}</span>
            </div>
            <div class="device-meta">
              <span>🕒 ${escapeHtml(fmtTime(d.last_seen_at))}</span>
            </div>
            <div class="device-meta">
              <span>📍 ${escapeHtml(coords)}</span>
              ${speed ? `<span>${speed}</span>` : ""}
              ${battery ? `<span>${battery}</span>` : ""}
            </div>
          </div>
        `;
      })
      .join("");

    el.querySelectorAll(".device-item").forEach((item) => {
      item.addEventListener("click", () => {
        state.selectedDeviceId = item.dataset.id;
        renderDeviceList();
        loadHistory();
      });
    });
  }

  // === History & Map Rendering ===
  async function loadHistory() {
    if (!state.selectedDeviceId) return;
    stopReplay();

    const fromVal = $("filter-from").value;
    const toVal = $("filter-to").value;
    const params = new URLSearchParams({
      device_id: state.selectedDeviceId,
      limit: "5000",
    });
    if (fromVal) params.set("from", new Date(fromVal).toISOString());
    if (toVal) params.set("to", new Date(toVal).toISOString());

    setToast("Đang tải lịch sử lộ trình...");
    try {
      const data = await apiFetch(`/api/v1/locations?${params.toString()}`);
      state.points = data.points || [];
      state.stayPoints = data.stay_points || [];
      updateQuotaBadge(data.daily_geocode_used, data.daily_geocode_limit);

      renderSummary();
      renderHistoryTable();
      renderMapTrack();
      setupReplayControls();

      $("btn-resolve-all").disabled = state.points.length === 0;
      setToast(`Đã tải ${state.points.length} điểm lịch sử.`);

      // Smart automatic Lazy Geocode for key points only (start, end, stay points)
      autoResolveKeyPoints();
    } catch (err) {
      if (err.message !== "Unauthorized") {
        setToast(`Lỗi tải lịch sử: ${err.message}`);
      }
    }
  }

  function renderSummary() {
    const el = $("track-summary");
    if (!state.selectedDeviceId || state.points.length === 0) {
      el.classList.add("hidden");
      return;
    }
    el.classList.remove("hidden");

    let distMeters = 0;
    for (let i = 1; i < state.points.length; i++) {
      distMeters += haversineMeters(
        state.points[i - 1].latitude,
        state.points[i - 1].longitude,
        state.points[i].latitude,
        state.points[i].longitude
      );
    }

    $("sum-device").textContent = state.selectedDeviceId;
    $("sum-points").textContent = String(state.points.length);
    $("sum-distance").textContent = `${(distMeters / 1000).toFixed(2)} km`;
    $("sum-stays").textContent = String(state.stayPoints.length);
  }

  function clearMapOverlays() {
    if (state.polyline) {
      state.polyline.setMap(null);
      state.polyline = null;
    }
    state.markers.forEach((m) => m.setMap(null));
    state.markers = [];
    state.stayMarkers.forEach((m) => m.setMap(null));
    state.stayMarkers = [];
    if (state.replayMarker) {
      state.replayMarker.setMap(null);
      state.replayMarker = null;
    }
  }

  function renderMapTrack() {
    if (!state.map || !window.google?.maps) return;
    clearMapOverlays();

    if (state.points.length === 0) return;

    const bounds = new google.maps.LatLngBounds();
    const path = state.points.map((p) => {
      const pos = { lat: p.latitude, lng: p.longitude };
      bounds.extend(pos);
      return pos;
    });

    // Route Polyline with directional arrows
    state.polyline = new google.maps.Polyline({
      path,
      geodesic: true,
      strokeColor: "#3b82f6",
      strokeOpacity: 0.9,
      strokeWeight: 4,
      icons: [
        {
          icon: {
            path: google.maps.SymbolPath.FORWARD_CLOSED_ARROW,
            scale: 2.6,
            strokeColor: "#93c5fd",
            fillColor: "#1d4ed8",
            fillOpacity: 1,
          },
          offset: "0",
          repeat: "90px",
        },
      ],
      map: state.map,
    });

    const showHistoryMarkers = $("chk-markers").checked;
    const total = state.points.length;
    // Cap rendered intermediate markers at ~400 for smooth 60fps map interaction
    const step = total > 400 ? Math.ceil(total / 400) : 1;

    state.points.forEach((p, idx) => {
      const isStart = idx === 0;
      const isEnd = idx === total - 1;
      if (!isStart && !isEnd && (!showHistoryMarkers || idx % step !== 0)) return;

      const icon = isStart
        ? {
            path: google.maps.SymbolPath.CIRCLE,
            scale: 8,
            fillColor: "#10b981",
            fillOpacity: 1,
            strokeColor: "#ffffff",
            strokeWeight: 2,
          }
        : isEnd
        ? {
            path: google.maps.SymbolPath.CIRCLE,
            scale: 9,
            fillColor: "#ef4444",
            fillOpacity: 1,
            strokeColor: "#ffffff",
            strokeWeight: 2,
          }
        : {
            path: google.maps.SymbolPath.CIRCLE,
            scale: 4.5,
            fillColor: "#3b82f6",
            fillOpacity: 0.85,
            strokeColor: "#ffffff",
            strokeWeight: 1,
          };

      const marker = new google.maps.Marker({
        position: { lat: p.latitude, lng: p.longitude },
        map: state.map,
        icon,
        zIndex: isEnd ? 30 : isStart ? 25 : 10,
        title: isStart ? "Điểm bắt đầu" : isEnd ? "Điểm mới nhất" : `Điểm #${idx + 1}`,
      });

      marker.addListener("click", () => focusPoint(idx, marker));
      state.markers.push(marker);
    });

    // Stay Point Markers
    if ($("chk-stays").checked) {
      state.stayPoints.forEach((sp, i) => {
        const mins = Math.round(sp.duration_seconds / 60);
        const m = new google.maps.Marker({
          position: { lat: sp.latitude, lng: sp.longitude },
          map: state.map,
          zIndex: 20,
          label: { text: `P${i + 1}`, color: "#ffffff", fontSize: "10px", fontWeight: "700" },
          icon: {
            path: google.maps.SymbolPath.CIRCLE,
            scale: 11,
            fillColor: "#f59e0b",
            fillOpacity: 0.95,
            strokeColor: "#ffffff",
            strokeWeight: 2,
          },
          title: `Điểm dừng ${mins} phút`,
        });
        m.addListener("click", () => {
          const content = `
            <div class="iw-box">
              <div class="iw-title">Điểm dừng #${i + 1} (${mins} phút)</div>
              <div>Từ: ${escapeHtml(fmtTime(sp.started_at))}</div>
              <div>Đến: ${escapeHtml(fmtTime(sp.ended_at))}</div>
              <div class="iw-addr">${escapeHtml(sp.address || "Chưa có địa chỉ — bấm điểm gốc để tra")}</div>
              <div>Tọa độ: ${sp.latitude.toFixed(6)}, ${sp.longitude.toFixed(6)}</div>
            </div>`;
          state.infoWindow.setContent(content);
          state.infoWindow.open(state.map, m);
        });
        state.stayMarkers.push(m);
      });
    }

    state.map.fitBounds(bounds, 48);
  }

  function buildInfoWindowHtml(p, idx, loadingAddr = false) {
    const addrHtml = p.address
      ? escapeHtml(p.address)
      : loadingAddr
      ? "<em>Đang tra địa chỉ (Lazy Geocode)...</em>"
      : "<em>Chưa có địa chỉ trong cache</em>";
    const speedKmh = ((p.speed || 0) * 3.6).toFixed(1);
    const bat = p.battery_level != null && p.battery_level >= 0 ? `${p.battery_level}%` : "—";
    return `
      <div class="iw-box">
        <div class="iw-title">Điểm #${idx + 1} — ${escapeHtml(fmtTime(p.recorded_at))}</div>
        <div class="iw-addr">📍 ${addrHtml}</div>
        <div>Tọa độ: <strong>${p.latitude.toFixed(6)}, ${p.longitude.toFixed(6)}</strong></div>
        <div>Geohash-8: <code>${escapeHtml(p.geohash)}</code></div>
        <div>Tốc độ: ${speedKmh} km/h · Chính xác: ${(p.accuracy || 0).toFixed(1)}m · Pin: ${bat}</div>
      </div>
    `;
  }

  async function focusPoint(idx, anchorMarker = null) {
    const p = state.points[idx];
    if (!p) return;

    state.selectedRowIdx = idx;
    highlightSelectedRow();

    if (state.map && state.infoWindow) {
      const pos = { lat: p.latitude, lng: p.longitude };
      state.map.panTo(pos);
      if (state.map.getZoom() < 15) state.map.setZoom(16);

      const needFetch = !p.address;
      state.infoWindow.setContent(buildInfoWindowHtml(p, idx, needFetch));
      if (anchorMarker) {
        state.infoWindow.open(state.map, anchorMarker);
      } else {
        state.infoWindow.setPosition(pos);
        state.infoWindow.open(state.map);
      }

      // Lazy On-Demand Geocode on click if uncached
      if (needFetch) {
        await resolveGeocodeBatch([{ latitude: p.latitude, longitude: p.longitude, geohash: p.geohash }]);
        state.infoWindow.setContent(buildInfoWindowHtml(state.points[idx], idx, false));
      }
    }
  }

  // === Lazy Reverse Geocoding ===
  async function autoResolveKeyPoints() {
    if (state.points.length === 0) return;
    const candidates = [];
    const first = state.points[0];
    const last = state.points[state.points.length - 1];
    if (!first.address) candidates.push(first);
    if (!last.address) candidates.push(last);
    state.stayPoints.forEach((sp) => {
      if (!sp.address) candidates.push(sp);
    });
    if (candidates.length === 0) return;

    await resolveGeocodeBatch(
      candidates.slice(0, 15).map((c) => ({
        latitude: c.latitude,
        longitude: c.longitude,
        geohash: c.geohash,
      }))
    );
  }

  async function resolveAllUncachedPoints() {
    const seen = new Set();
    const uncached = [];
    for (const p of state.points) {
      if (!p.address && !seen.has(p.geohash)) {
        seen.add(p.geohash);
        uncached.push({ latitude: p.latitude, longitude: p.longitude, geohash: p.geohash });
      }
    }
    if (uncached.length === 0) {
      setToast("Toàn bộ điểm trên lộ trình đã có địa chỉ trong cache!");
      return;
    }

    $("btn-resolve-all").disabled = true;
    setToast(`Đang Lazy Geocode ${Math.min(uncached.length, 100)} ô Geohash-8 mới...`);
    try {
      await resolveGeocodeBatch(uncached.slice(0, 100));
    } finally {
      $("btn-resolve-all").disabled = false;
    }
  }

  async function resolveGeocodeBatch(points) {
    if (!points.length) return;
    try {
      const data = await apiFetch("/api/v1/geocode/resolve", {
        method: "POST",
        body: JSON.stringify({ points }),
      });
      updateQuotaBadge(data.daily_geocode_used, data.daily_geocode_limit, data.provider);

      const addrByGh = new Map();
      let cacheHits = 0;
      let apiCalls = 0;
      let quotaHit = false;

      for (const item of data.items || []) {
        if (item.address) addrByGh.set(item.geohash, item.address);
        if (item.cache_hit) cacheHits++;
        else if (item.quota_exceeded) quotaHit = true;
        else apiCalls++;
      }

      state.points.forEach((p) => {
        if (addrByGh.has(p.geohash)) p.address = addrByGh.get(p.geohash);
      });
      state.stayPoints.forEach((sp) => {
        if (addrByGh.has(sp.geohash)) sp.address = addrByGh.get(sp.geohash);
      });

      renderHistoryTable();
      if (quotaHit) {
        setToast(`Đã chạm trần Geocode ngày (${data.daily_geocode_used}/${data.daily_geocode_limit}).`);
      } else {
        setToast(`Geocode xong: ${cacheHits} cache hit, ${apiCalls} API call.`);
      }
    } catch (err) {
      setToast(`Lỗi tra địa chỉ: ${err.message}`);
    }
  }

  // === Table ===
  function renderHistoryTable() {
    const tbody = $("history-tbody");
    $("table-count").textContent = String(state.points.length);

    if (state.points.length === 0) {
      tbody.innerHTML = `<tr><td colspan="7" class="empty-cell">Không có điểm vị trí nào trong khoảng thời gian này.</td></tr>`;
      return;
    }

    // Show newest first in table for quick inspection, preserving original index
    const rowsHtml = [];
    for (let i = state.points.length - 1; i >= 0; i--) {
      const p = state.points[i];
      const selected = i === state.selectedRowIdx ? "selected" : "";
      const addrCell = p.address
        ? `<td class="addr-cell" title="${escapeHtml(p.address)}">${escapeHtml(p.address)}</td>`
        : `<td class="addr-cell addr-missing">Bấm để tra địa chỉ...</td>`;
      const speed = `${((p.speed || 0) * 3.6).toFixed(1)} km/h`;
      const acc = `${(p.accuracy || 0).toFixed(1)}m`;
      const bat = p.battery_level != null && p.battery_level >= 0 ? `${p.battery_level}%` : "—";

      rowsHtml.push(`
        <tr data-idx="${i}" class="${selected}">
          <td>${i + 1}</td>
          <td>${escapeHtml(fmtTime(p.recorded_at))}</td>
          <td style="font-family:monospace">${p.latitude.toFixed(6)}, ${p.longitude.toFixed(6)}</td>
          ${addrCell}
          <td>${speed}</td>
          <td>${acc}</td>
          <td>${bat}</td>
        </tr>
      `);
    }

    tbody.innerHTML = rowsHtml.join("");
    tbody.querySelectorAll("tr[data-idx]").forEach((tr) => {
      tr.addEventListener("click", () => focusPoint(Number(tr.dataset.idx)));
    });
  }

  function highlightSelectedRow() {
    $("history-tbody")
      .querySelectorAll("tr[data-idx]")
      .forEach((tr) => {
        tr.classList.toggle("selected", Number(tr.dataset.idx) === state.selectedRowIdx);
      });
  }

  // === Timeline Replay ===
  function setupReplayControls() {
    const bar = $("replay-bar");
    if (state.points.length < 2) {
      bar.classList.add("hidden");
      return;
    }
    bar.classList.remove("hidden");
    const slider = $("replay-slider");
    slider.max = String(state.points.length - 1);
    slider.value = "0";
    state.replayIndex = 0;
    updateReplayLabel();
  }

  function updateReplayLabel() {
    const p = state.points[state.replayIndex];
    $("replay-label").textContent = p
      ? `${state.replayIndex + 1}/${state.points.length} · ${fmtTime(p.recorded_at)}`
      : "0 / 0";
  }

  function moveReplayMarker(idx) {
    state.replayIndex = idx;
    $("replay-slider").value = String(idx);
    updateReplayLabel();

    const p = state.points[idx];
    if (!p || !state.map || !window.google?.maps) return;
    const pos = { lat: p.latitude, lng: p.longitude };
    if (!state.replayMarker) {
      state.replayMarker = new google.maps.Marker({
        position: pos,
        map: state.map,
        zIndex: 50,
        icon: {
          path: google.maps.SymbolPath.CIRCLE,
          scale: 10,
          fillColor: "#a855f7",
          fillOpacity: 1,
          strokeColor: "#ffffff",
          strokeWeight: 3,
        },
        title: "Vị trí phát lại",
      });
    } else {
      state.replayMarker.setPosition(pos);
    }
    state.map.panTo(pos);
  }

  function stopReplay() {
    if (state.replayTimer) {
      clearInterval(state.replayTimer);
      state.replayTimer = null;
    }
    $("btn-replay-toggle").textContent = "▶ Phát lại";
  }

  function toggleReplay() {
    if (state.replayTimer) {
      stopReplay();
      return;
    }
    if (state.points.length < 2) return;
    if (state.replayIndex >= state.points.length - 1) state.replayIndex = 0;

    $("btn-replay-toggle").textContent = "⏸ Tạm dừng";
    const intervalMs = Number($("replay-speed").value) || 180;
    moveReplayMarker(state.replayIndex);
    state.replayTimer = setInterval(() => {
      if (state.replayIndex >= state.points.length - 1) {
        stopReplay();
        return;
      }
      moveReplayMarker(state.replayIndex + 1);
    }, intervalMs);
  }

  // === Bootstrap & Events ===
  async function bootstrap() {
    applyPresetHours(24);
    try {
      const resp = await fetch("/api/v1/admin/config", { credentials: "same-origin" });
      state.config = await resp.json();
      updateQuotaBadge(
        state.config.daily_geocode_used,
        state.config.daily_geocode_limit,
        state.config.geocoder_provider
      );

      if (state.config.auth_enabled) {
        $("btn-logout").classList.remove("hidden");
      }

      if (state.config.auth_enabled && !state.config.authenticated) {
        showLogin(true);
        return;
      }

      showLogin(false);
      ensureGoogleMapsLoaded();
      await loadDevices();
    } catch (err) {
      setToast(`Không kết nối được server: ${err.message}`);
    }
  }

  function bindEvents() {
    $("login-form").addEventListener("submit", async (e) => {
      e.preventDefault();
      $("login-error").classList.add("hidden");
      try {
        await apiFetch("/api/v1/admin/login", {
          method: "POST",
          body: JSON.stringify({
            username: $("login-username").value.trim(),
            password: $("login-password").value,
          }),
        });
        showLogin(false);
        await bootstrap();
      } catch (err) {
        $("login-error").textContent = err.message || "Sai tài khoản hoặc mật khẩu";
        $("login-error").classList.remove("hidden");
      }
    });

    $("btn-logout").addEventListener("click", async () => {
      await fetch("/api/v1/admin/logout", { method: "POST", credentials: "same-origin" });
      showLogin(true);
    });

    const openSettings = () => {
      $("input-maps-key").value = localStorage.getItem(LS_MAPS_KEY) || "";
      $("settings-overlay").classList.remove("hidden");
    };
    $("btn-settings").addEventListener("click", openSettings);
    $("btn-open-settings-inline").addEventListener("click", openSettings);
    $("btn-close-settings").addEventListener("click", () =>
      $("settings-overlay").classList.add("hidden")
    );
    $("btn-save-maps-key").addEventListener("click", () => {
      const key = $("input-maps-key").value.trim();
      if (key) localStorage.setItem(LS_MAPS_KEY, key);
      $("settings-overlay").classList.add("hidden");
      state.map = null;
      state.mapsLoaded = false;
      ensureGoogleMapsLoaded();
    });
    $("btn-clear-maps-key").addEventListener("click", () => {
      localStorage.removeItem(LS_MAPS_KEY);
      $("input-maps-key").value = "";
      setToast("Đã xóa Google Maps Key lưu trên trình duyệt.");
    });

    $("btn-refresh-devices").addEventListener("click", loadDevices);
    let searchTimer = null;
    $("device-search").addEventListener("input", () => {
      clearTimeout(searchTimer);
      searchTimer = setTimeout(loadDevices, 250);
    });

    document.querySelectorAll(".btn-chip").forEach((btn) => {
      btn.addEventListener("click", () => {
        document.querySelectorAll(".btn-chip").forEach((b) => b.classList.remove("active"));
        btn.classList.add("active");
        applyPresetHours(Number(btn.dataset.hours));
        if (state.selectedDeviceId) loadHistory();
      });
    });

    $("btn-load-history").addEventListener("click", loadHistory);
    $("chk-markers").addEventListener("change", renderMapTrack);
    $("chk-stays").addEventListener("change", renderMapTrack);
    $("btn-resolve-all").addEventListener("click", resolveAllUncachedPoints);

    $("chk-autorefresh").addEventListener("change", (e) => {
      if (state.autoRefreshTimer) {
        clearInterval(state.autoRefreshTimer);
        state.autoRefreshTimer = null;
      }
      if (e.target.checked) {
        state.autoRefreshTimer = setInterval(() => {
          loadDevices();
          if (state.selectedDeviceId) loadHistory();
        }, 10000);
      }
    });

    $("btn-replay-toggle").addEventListener("click", toggleReplay);
    $("replay-slider").addEventListener("input", (e) => {
      stopReplay();
      moveReplayMarker(Number(e.target.value));
    });
    $("replay-speed").addEventListener("change", () => {
      if (state.replayTimer) {
        stopReplay();
        toggleReplay();
      }
    });
  }

  bindEvents();
  bootstrap();
})();
