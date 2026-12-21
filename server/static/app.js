(() => {
  const LS_MAPS_KEY = "lt_google_maps_api_key";
  const LS_MAP_ENGINE = "lt_map_engine";

  function isWebGLAvailable() {
    try {
      const canvas = document.createElement("canvas");
      const gl =
        canvas.getContext("webgl2", { failIfMajorPerformanceCaveat: false }) ||
        canvas.getContext("webgl", { failIfMajorPerformanceCaveat: false }) ||
        canvas.getContext("experimental-webgl");
      return Boolean(gl);
    } catch {
      return false;
    }
  }

  const HAS_WEBGL = isWebGLAvailable();

  // Vietnam geographic bounds (mainland + Hoang Sa & Truong Sa archipelagos)
  const VN_BOUNDS_LEAFLET = [[5.5, 101.5], [24.0, 118.5]];
  const VN_BOUNDS_MAPLIBRE = [[101.5, 5.5], [118.5, 24.0]];
  const VN_SOVEREIGNTY_LABELS = [
    { name: "Quần đảo Hoàng Sa", sub: "(Việt Nam)", lat: 16.50, lng: 112.00 },
    { name: "Quần đảo Trường Sa", sub: "(Việt Nam)", lat: 9.50, lng: 114.20 },
  ];

  const state = {
    config: null,
    devices: [],
    selectedDeviceId: null,
    points: [],
    stayPoints: [],
    mapEngine: localStorage.getItem(LS_MAP_ENGINE) || (HAS_WEBGL ? "selfhosted-light" : "leaflet-light"),

    // MapLibre (Self-Hosted WebGL PMTiles)
    mlMap: null,
    mlReady: false,
    mlPopup: null,
    mlStayMarkers: [],
    mlReplayMarker: null,
    pmtilesRegistered: false,

    // Leaflet + protomaps-leaflet (Self-Hosted 2D Canvas PMTiles — NO WebGL needed!)
    lfMap: null,
    lfBaseLayer: null,
    lfLabelLayer: null,
    lfTrackLayer: null,
    lfReplayMarker: null,
    lfPopup: null,

    // Google Maps (Optional)
    gMap: null,
    gMapsLoaded: false,
    gInfoWindow: null,
    gPolyline: null,
    gMarkers: [],
    gStayMarkers: [],
    gReplayMarker: null,

    replayTimer: null,
    replayIndex: 0,
    autoRefreshTimer: null,
    selectedRowIdx: -1,
  };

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

  function isLeafletMode() {
    return state.mapEngine === "leaflet-light" || state.mapEngine === "leaflet-dark";
  }

  function isMapLibreMode() {
    return state.mapEngine === "selfhosted-light" || state.mapEngine === "selfhosted-dark";
  }

  function updateBadges(used, limit, provider) {
    const prov = provider || state.config?.geocoder_provider || "";
    const sh = state.config?.geocoder_selfhosted ? " · Self-host" : "";
    $("quota-badge").textContent = `Geocode (${prov}${sh}): ${used ?? 0} / ${limit ?? 0}`;

    if (state.mapEngine === "google") {
      $("map-badge").textContent = "Map: Google Maps";
    } else if (isLeafletMode()) {
      $("map-badge").textContent = state.config?.pmtiles_available
        ? "Map: Self-hosted 2D PMTiles"
        : "Map: OSM 2D";
    } else if (state.config?.pmtiles_available) {
      $("map-badge").textContent = "Map: Self-hosted WebGL PMTiles";
    } else {
      $("map-badge").textContent = "Map: OSM Raster";
    }
  }

  // =========================================================================
  // MAP ENGINE 1: SELF-HOSTED 2D CANVAS (LEAFLET + PROTOMAPS-LEAFLET — NO WEBGL!)
  // =========================================================================
  function ensureLeafletInitialized() {
    $("map-libre").classList.add("hidden");
    $("map-google").classList.add("hidden");
    $("map-placeholder").classList.add("hidden");
    $("map-leaflet").classList.remove("hidden");

    const flavor = state.mapEngine === "leaflet-dark" ? "dark" : "light";

    if (!state.lfMap) {
      state.lfMap = window.L.map("map-leaflet", {
        center: [21.028511, 105.854165],
        zoom: 12,
        minZoom: 5,
        maxBounds: VN_BOUNDS_LEAFLET,
        maxBoundsViscosity: 0.85,
        preferCanvas: true,
      });
      state.lfMap.attributionControl.setPrefix(false);
      state.lfLabelLayer = window.L.layerGroup().addTo(state.lfMap);
      state.lfTrackLayer = window.L.layerGroup().addTo(state.lfMap);
      state.lfPopup = window.L.popup({ maxWidth: 300 });
    }

    if (state.lfBaseLayer) {
      state.lfMap.removeLayer(state.lfBaseLayer);
      state.lfBaseLayer = null;
    }

    const origin = window.location.origin;
    if (state.config?.pmtiles_available && window.protomapsL) {
      state.lfBaseLayer = window.protomapsL.leafletLayer({
        url: `${origin}${state.config.pmtiles_url}`,
        flavor,
        lang: "vi",
        attribution: '© <a href="https://openstreetmap.org/copyright" target="_blank">OpenStreetMap</a> contributors',
      });
    } else {
      state.lfBaseLayer = window.L.tileLayer("https://tile.openstreetmap.org/{z}/{x}/{y}.png", {
        maxZoom: 19,
        attribution: "© OpenStreetMap contributors",
      });
    }
    state.lfBaseLayer.addTo(state.lfMap);

    // Render Vietnamese sovereignty labels (Hoang Sa & Truong Sa)
    if (state.lfLabelLayer) {
      state.lfLabelLayer.clearLayers();
      const darkCls = flavor === "dark" ? " dark" : "";
      VN_SOVEREIGNTY_LABELS.forEach((lbl) => {
        const icon = window.L.divIcon({
          className: "leaflet-div-icon-clean",
          html: `<div class="vn-island-label${darkCls}">${lbl.name}<div class="vn-island-sub">${lbl.sub}</div></div>`,
          iconSize: [140, 28],
          iconAnchor: [70, 14],
        });
        window.L.marker([lbl.lat, lbl.lng], { icon, interactive: false, zIndexOffset: 50 }).addTo(state.lfLabelLayer);
      });
    }

    setTimeout(() => state.lfMap && state.lfMap.invalidateSize(), 50);
    renderMapTrack();
  }

  function clearLeafletOverlays() {
    if (state.lfTrackLayer) state.lfTrackLayer.clearLayers();
    if (state.lfReplayMarker && state.lfMap) {
      state.lfMap.removeLayer(state.lfReplayMarker);
      state.lfReplayMarker = null;
    }
    if (state.lfMap) state.lfMap.closePopup();
  }

  function renderLeafletTrack() {
    if (!state.lfMap || !state.lfTrackLayer) return;
    clearLeafletOverlays();
    if (state.points.length === 0) return;

    const latlngs = state.points.map((p) => [p.latitude, p.longitude]);

    // Casing + Blue Polyline
    window.L.polyline(latlngs, { color: "#1e3a8a", weight: 6, opacity: 0.35 }).addTo(state.lfTrackLayer);
    window.L.polyline(latlngs, { color: "#3b82f6", weight: 3.5, opacity: 0.92 }).addTo(state.lfTrackLayer);

    const showHistoryMarkers = $("chk-markers").checked;
    const total = state.points.length;
    const step = total > 600 ? Math.ceil(total / 600) : 1;

    state.points.forEach((p, idx) => {
      const isStart = idx === 0;
      const isEnd = idx === total - 1;
      if (!isStart && !isEnd && (!showHistoryMarkers || idx % step !== 0)) return;

      const marker = window.L.circleMarker([p.latitude, p.longitude], {
        radius: isEnd ? 8.5 : isStart ? 7.5 : 4.5,
        fillColor: isEnd ? "#ef4444" : isStart ? "#10b981" : "#3b82f6",
        color: "#ffffff",
        weight: isEnd ? 2.5 : isStart ? 2 : 1.2,
        fillOpacity: isEnd || isStart ? 1 : 0.85,
      }).addTo(state.lfTrackLayer);

      marker.on("click", () => focusPoint(idx));
    });

    if ($("chk-stays").checked) {
      state.stayPoints.forEach((sp, i) => {
        const mins = Math.round(sp.duration_seconds / 60);
        const icon = window.L.divIcon({
          className: "leaflet-div-icon-clean",
          html: `<div class="ml-stay-pin" title="Điểm dừng ${mins} phút">P${i + 1}</div>`,
          iconSize: [24, 24],
          iconAnchor: [12, 12],
        });
        const m = window.L.marker([sp.latitude, sp.longitude], { icon, zIndexOffset: 200 }).addTo(state.lfTrackLayer);
        m.on("click", () => {
          const html = `
            <div class="iw-box">
              <div class="iw-title">Điểm dừng #${i + 1} (${mins} phút)</div>
              <div>Từ: ${escapeHtml(fmtTime(sp.started_at))}</div>
              <div>Đến: ${escapeHtml(fmtTime(sp.ended_at))}</div>
              <div class="iw-addr">${escapeHtml(sp.address || "Chưa có địa chỉ — bấm điểm gốc để tra")}</div>
              <div>Tọa độ: ${sp.latitude.toFixed(6)}, ${sp.longitude.toFixed(6)}</div>
            </div>`;
          state.lfPopup.setLatLng([sp.latitude, sp.longitude]).setContent(html).openOn(state.lfMap);
        });
      });
    }

    if (latlngs.length === 1) {
      state.lfMap.setView(latlngs[0], 15);
    } else {
      state.lfMap.fitBounds(window.L.latLngBounds(latlngs), { padding: [48, 48], maxZoom: 16 });
    }
  }

  // =========================================================================
  // MAP ENGINE 2: SELF-HOSTED WEBGL (MAPLIBRE GL JS + PMTILES)
  // =========================================================================
  function buildMapLibreStyle(flavorName) {
    const origin = window.location.origin;
    if (state.config?.pmtiles_available && window.pmtiles && window.basemaps) {
      const pmtilesUrl = `pmtiles://${origin}${state.config.pmtiles_url}`;
      const spriteTheme = flavorName === "dark" ? "dark" : "light";
      return {
        version: 8,
        glyphs: `${origin}/fonts/{fontstack}/{range}.pbf`,
        sprite: `${origin}/sprites/v4/${spriteTheme}`,
        sources: {
          protomaps: {
            type: "vector",
            url: pmtilesUrl,
            attribution: '© <a href="https://openstreetmap.org/copyright" target="_blank">OpenStreetMap</a> contributors',
          },
        },
        layers: window.basemaps.layers(
          "protomaps",
          window.basemaps.namedFlavor(flavorName),
          { lang: "vi" }
        ),
      };
    }

    return {
      version: 8,
      sources: {
        osm: {
          type: "raster",
          tiles: ["https://tile.openstreetmap.org/{z}/{x}/{y}.png"],
          tileSize: 256,
          attribution: "© OpenStreetMap contributors",
        },
      },
      layers: [{ id: "osm-tiles", type: "raster", source: "osm" }],
    };
  }

  function ensureMapLibreInitialized() {
    if (!HAS_WEBGL) {
      // Automatically fall back to 2D Canvas Leaflet PMTiles when browser disables WebGL
      const fallback = state.mapEngine === "selfhosted-dark" ? "leaflet-dark" : "leaflet-light";
      state.mapEngine = fallback;
      $("map-engine-select").value = fallback;
      updateBadges(state.config?.daily_geocode_used, state.config?.daily_geocode_limit);
      setToast("Trình duyệt đang tắt WebGL → tự động chuyển sang bản đồ Self-hosted 2D Canvas.");
      ensureLeafletInitialized();
      return;
    }

    $("map-leaflet").classList.add("hidden");
    $("map-google").classList.add("hidden");
    $("map-placeholder").classList.add("hidden");
    $("map-libre").classList.remove("hidden");

    const flavor = state.mapEngine === "selfhosted-dark" ? "dark" : "light";

    if (!state.pmtilesRegistered && window.pmtiles && window.maplibregl) {
      const protocol = new window.pmtiles.Protocol();
      window.maplibregl.addProtocol("pmtiles", protocol.tile);
      state.pmtilesRegistered = true;
    }

    if (state.mlMap) {
      state.mlReady = false;
      state.mlMap.setStyle(buildMapLibreStyle(flavor));
      state.mlMap.once("style.load", () => {
        ensureMapLibreTrackLayers();
        state.mlReady = true;
        renderMapTrack();
      });
      state.mlMap.resize();
      return;
    }

    try {
      state.mlMap = new window.maplibregl.Map({
        container: "map-libre",
        style: buildMapLibreStyle(flavor),
        center: [105.854165, 21.028511],
        zoom: 12,
        minZoom: 5,
        maxBounds: VN_BOUNDS_MAPLIBRE,
        attributionControl: true,
      });
      state.mlMap.addControl(new window.maplibregl.NavigationControl(), "top-right");
      state.mlPopup = new window.maplibregl.Popup({ closeOnClick: true, maxWidth: "300px" });

      state.mlMap.on("load", () => {
        ensureMapLibreTrackLayers();
        state.mlReady = true;
        if (state.points.length > 0) renderMapTrack();
      });
    } catch {
      const fallback = state.mapEngine === "selfhosted-dark" ? "leaflet-dark" : "leaflet-light";
      state.mapEngine = fallback;
      $("map-engine-select").value = fallback;
      updateBadges(state.config?.daily_geocode_used, state.config?.daily_geocode_limit);
      setToast("WebGL không khả dụng → tự động chuyển sang bản đồ Self-hosted 2D Canvas.");
      ensureLeafletInitialized();
    }
  }

  function ensureMapLibreTrackLayers() {
    const map = state.mlMap;
    if (!map) return;

    // Vietnamese sovereignty labels (Hoang Sa & Truong Sa)
    if (!map.getSource("vn-sovereignty-labels")) {
      map.addSource("vn-sovereignty-labels", {
        type: "geojson",
        data: {
          type: "FeatureCollection",
          features: VN_SOVEREIGNTY_LABELS.map((lbl) => ({
            type: "Feature",
            geometry: { type: "Point", coordinates: [lbl.lng, lbl.lat] },
            properties: { label: `${lbl.name}\n${lbl.sub}` },
          })),
        },
      });
    }
    if (!map.getLayer("vn-sovereignty-labels-layer")) {
      const isDark = state.mapEngine === "selfhosted-dark";
      map.addLayer({
        id: "vn-sovereignty-labels-layer",
        type: "symbol",
        source: "vn-sovereignty-labels",
        layout: {
          "text-field": ["get", "label"],
          "text-font": ["Noto Sans Medium"],
          "text-size": 12,
          "text-anchor": "center",
          "text-allow-overlap": true,
        },
        paint: {
          "text-color": isDark ? "#bfdbfe" : "#1e3a8a",
          "text-halo-color": isDark ? "#0f172a" : "#ffffff",
          "text-halo-width": 1.8,
        },
      });
    }

    if (!map.getSource("track-line")) {
      map.addSource("track-line", { type: "geojson", data: { type: "FeatureCollection", features: [] } });
    }
    if (!map.getSource("track-points")) {
      map.addSource("track-points", { type: "geojson", data: { type: "FeatureCollection", features: [] } });
    }

    if (!map.getLayer("track-line-casing")) {
      map.addLayer({
        id: "track-line-casing",
        type: "line",
        source: "track-line",
        layout: { "line-join": "round", "line-cap": "round" },
        paint: { "line-color": "#1e3a8a", "line-width": 6, "line-opacity": 0.45 },
      });
    }
    if (!map.getLayer("track-line-layer")) {
      map.addLayer({
        id: "track-line-layer",
        type: "line",
        source: "track-line",
        layout: { "line-join": "round", "line-cap": "round" },
        paint: { "line-color": "#3b82f6", "line-width": 3.5, "line-opacity": 0.92 },
      });
    }
    if (!map.getLayer("track-points-layer")) {
      map.addLayer({
        id: "track-points-layer",
        type: "circle",
        source: "track-points",
        paint: {
          "circle-radius": ["match", ["get", "role"], "end", 8.5, "start", 7.5, 4.5],
          "circle-color": ["match", ["get", "role"], "end", "#ef4444", "start", "#10b981", "#3b82f6"],
          "circle-stroke-color": "#ffffff",
          "circle-stroke-width": ["match", ["get", "role"], "end", 2.5, "start", 2, 1.2],
        },
      });
      map.on("mouseenter", "track-points-layer", () => { map.getCanvas().style.cursor = "pointer"; });
      map.on("mouseleave", "track-points-layer", () => { map.getCanvas().style.cursor = ""; });
      map.on("click", "track-points-layer", (e) => {
        const feat = e.features && e.features[0];
        if (feat) focusPoint(Number(feat.properties.idx));
      });
    }
  }

  function clearMapLibreOverlays() {
    if (state.mlMap && state.mlReady) {
      const lineSrc = state.mlMap.getSource("track-line");
      if (lineSrc) lineSrc.setData({ type: "FeatureCollection", features: [] });
      const ptSrc = state.mlMap.getSource("track-points");
      if (ptSrc) ptSrc.setData({ type: "FeatureCollection", features: [] });
    }
    state.mlStayMarkers.forEach((m) => m.remove());
    state.mlStayMarkers = [];
    if (state.mlReplayMarker) { state.mlReplayMarker.remove(); state.mlReplayMarker = null; }
    if (state.mlPopup) state.mlPopup.remove();
  }

  function renderMapLibreTrack() {
    if (!state.mlMap || !state.mlReady) return;
    clearMapLibreOverlays();
    if (state.points.length === 0) return;

    const coords = state.points.map((p) => [p.longitude, p.latitude]);
    const lineSrc = state.mlMap.getSource("track-line");
    if (lineSrc) lineSrc.setData({ type: "Feature", geometry: { type: "LineString", coordinates: coords } });

    const showHistoryMarkers = $("chk-markers").checked;
    const total = state.points.length;
    const step = total > 800 ? Math.ceil(total / 800) : 1;

    const pointFeatures = [];
    state.points.forEach((p, idx) => {
      const isStart = idx === 0;
      const isEnd = idx === total - 1;
      if (!isStart && !isEnd && (!showHistoryMarkers || idx % step !== 0)) return;
      pointFeatures.push({
        type: "Feature",
        geometry: { type: "Point", coordinates: [p.longitude, p.latitude] },
        properties: { idx, role: isEnd ? "end" : isStart ? "start" : "mid" },
      });
    });

    const ptSrc = state.mlMap.getSource("track-points");
    if (ptSrc) ptSrc.setData({ type: "FeatureCollection", features: pointFeatures });

    if ($("chk-stays").checked) {
      state.stayPoints.forEach((sp, i) => {
        const mins = Math.round(sp.duration_seconds / 60);
        const el = document.createElement("div");
        el.className = "ml-stay-pin";
        el.textContent = `P${i + 1}`;
        el.title = `Điểm dừng ${mins} phút`;
        el.addEventListener("click", (ev) => {
          ev.stopPropagation();
          const html = `
            <div class="iw-box">
              <div class="iw-title">Điểm dừng #${i + 1} (${mins} phút)</div>
              <div>Từ: ${escapeHtml(fmtTime(sp.started_at))}</div>
              <div>Đến: ${escapeHtml(fmtTime(sp.ended_at))}</div>
              <div class="iw-addr">${escapeHtml(sp.address || "Chưa có địa chỉ — bấm điểm gốc để tra")}</div>
              <div>Tọa độ: ${sp.latitude.toFixed(6)}, ${sp.longitude.toFixed(6)}</div>
            </div>`;
          state.mlPopup.setLngLat([sp.longitude, sp.latitude]).setHTML(html).addTo(state.mlMap);
        });
        state.mlStayMarkers.push(
          new window.maplibregl.Marker({ element: el }).setLngLat([sp.longitude, sp.latitude]).addTo(state.mlMap)
        );
      });
    }

    if (coords.length === 1) {
      state.mlMap.flyTo({ center: coords[0], zoom: 15, duration: 400 });
    } else {
      const bounds = new window.maplibregl.LngLatBounds();
      coords.forEach((c) => bounds.extend(c));
      state.mlMap.fitBounds(bounds, { padding: 54, maxZoom: 16, duration: 450 });
    }
  }

  // =========================================================================
  // MAP ENGINE 3: GOOGLE MAPS (OPTIONAL)
  // =========================================================================
  function getEffectiveMapsKey() {
    const serverKey = state.config?.google_maps_api_key || "";
    const localKey = localStorage.getItem(LS_MAPS_KEY) || "";
    return serverKey || localKey;
  }

  function ensureGoogleMapsLoaded() {
    $("map-libre").classList.add("hidden");
    $("map-leaflet").classList.add("hidden");
    $("map-google").classList.remove("hidden");

    const key = getEffectiveMapsKey();
    if (!key) {
      $("map-placeholder").classList.remove("hidden");
      return;
    }
    $("map-placeholder").classList.add("hidden");

    if (state.gMapsLoaded && state.gMap) {
      renderMapTrack();
      return;
    }

    if (window.google && window.google.maps) {
      initGoogleMap();
      return;
    }

    const existing = document.getElementById("gmaps-script");
    if (existing) existing.remove();

    window.__onGoogleMapsReady = () => initGoogleMap();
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

  function initGoogleMap() {
    if (state.gMap) return;
    state.gMapsLoaded = true;
    state.gMap = new google.maps.Map($("map-google"), {
      center: { lat: 21.028511, lng: 105.854165 },
      zoom: 12,
      mapTypeControl: true,
      streetViewControl: false,
      fullscreenControl: true,
    });
    state.gInfoWindow = new google.maps.InfoWindow();
    if (state.points.length > 0) renderMapTrack();
  }

  function clearGoogleOverlays() {
    if (state.gPolyline) { state.gPolyline.setMap(null); state.gPolyline = null; }
    state.gMarkers.forEach((m) => m.setMap(null));
    state.gMarkers = [];
    state.gStayMarkers.forEach((m) => m.setMap(null));
    state.gStayMarkers = [];
    if (state.gReplayMarker) { state.gReplayMarker.setMap(null); state.gReplayMarker = null; }
  }

  function renderGoogleTrack() {
    if (!state.gMap || !window.google?.maps) return;
    clearGoogleOverlays();
    if (state.points.length === 0) return;

    const bounds = new google.maps.LatLngBounds();
    const path = state.points.map((p) => {
      const pos = { lat: p.latitude, lng: p.longitude };
      bounds.extend(pos);
      return pos;
    });

    state.gPolyline = new google.maps.Polyline({
      path,
      geodesic: true,
      strokeColor: "#3b82f6",
      strokeOpacity: 0.9,
      strokeWeight: 4,
      map: state.gMap,
    });

    const showHistoryMarkers = $("chk-markers").checked;
    const total = state.points.length;
    const step = total > 400 ? Math.ceil(total / 400) : 1;

    state.points.forEach((p, idx) => {
      const isStart = idx === 0;
      const isEnd = idx === total - 1;
      if (!isStart && !isEnd && (!showHistoryMarkers || idx % step !== 0)) return;
      const icon = isStart
        ? { path: google.maps.SymbolPath.CIRCLE, scale: 8, fillColor: "#10b981", fillOpacity: 1, strokeColor: "#fff", strokeWeight: 2 }
        : isEnd
        ? { path: google.maps.SymbolPath.CIRCLE, scale: 9, fillColor: "#ef4444", fillOpacity: 1, strokeColor: "#fff", strokeWeight: 2 }
        : { path: google.maps.SymbolPath.CIRCLE, scale: 4.5, fillColor: "#3b82f6", fillOpacity: 0.85, strokeColor: "#fff", strokeWeight: 1 };

      const marker = new google.maps.Marker({
        position: { lat: p.latitude, lng: p.longitude },
        map: state.gMap,
        icon,
        zIndex: isEnd ? 30 : isStart ? 25 : 10,
      });
      marker.addListener("click", () => focusPoint(idx, marker));
      state.gMarkers.push(marker);
    });

    if ($("chk-stays").checked) {
      state.stayPoints.forEach((sp, i) => {
        const mins = Math.round(sp.duration_seconds / 60);
        const m = new google.maps.Marker({
          position: { lat: sp.latitude, lng: sp.longitude },
          map: state.gMap,
          zIndex: 20,
          label: { text: `P${i + 1}`, color: "#fff", fontSize: "10px", fontWeight: "700" },
          icon: { path: google.maps.SymbolPath.CIRCLE, scale: 11, fillColor: "#f59e0b", fillOpacity: 0.95, strokeColor: "#fff", strokeWeight: 2 },
        });
        m.addListener("click", () => {
          state.gInfoWindow.setContent(`
            <div class="iw-box">
              <div class="iw-title">Điểm dừng #${i + 1} (${mins} phút)</div>
              <div>Từ: ${escapeHtml(fmtTime(sp.started_at))}</div>
              <div>Đến: ${escapeHtml(fmtTime(sp.ended_at))}</div>
              <div class="iw-addr">${escapeHtml(sp.address || "Chưa có địa chỉ — bấm điểm gốc để tra")}</div>
              <div>Tọa độ: ${sp.latitude.toFixed(6)}, ${sp.longitude.toFixed(6)}</div>
            </div>`);
          state.gInfoWindow.open(state.gMap, m);
        });
        state.gStayMarkers.push(m);
      });
    }

    state.gMap.fitBounds(bounds, 48);
  }

  // =========================================================================
  // UNIFIED MAP DISPATCH
  // =========================================================================
  function activateMapEngine() {
    $("map-engine-select").value = state.mapEngine;
    updateBadges(state.config?.daily_geocode_used, state.config?.daily_geocode_limit);
    try {
      if (state.mapEngine === "google") {
        ensureGoogleMapsLoaded();
      } else if (isLeafletMode()) {
        ensureLeafletInitialized();
      } else {
        ensureMapLibreInitialized();
      }
    } catch (err) {
      setToast(`Lỗi khởi tạo bản đồ: ${err.message || err}`);
    }
  }

  function renderMapTrack() {
    if (state.mapEngine === "google") renderGoogleTrack();
    else if (isLeafletMode()) renderLeafletTrack();
    else renderMapLibreTrack();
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

  async function focusPoint(idx, anchorGoogleMarker = null) {
    const p = state.points[idx];
    if (!p) return;

    state.selectedRowIdx = idx;
    highlightSelectedRow();

    const needFetch = !p.address;

    if (state.mapEngine === "google") {
      if (state.gMap && state.gInfoWindow) {
        const pos = { lat: p.latitude, lng: p.longitude };
        state.gMap.panTo(pos);
        if (state.gMap.getZoom() < 15) state.gMap.setZoom(16);
        state.gInfoWindow.setContent(buildInfoWindowHtml(p, idx, needFetch));
        if (anchorGoogleMarker) state.gInfoWindow.open(state.gMap, anchorGoogleMarker);
        else { state.gInfoWindow.setPosition(pos); state.gInfoWindow.open(state.gMap); }
      }
    } else if (isLeafletMode()) {
      if (state.lfMap && state.lfPopup) {
        const ll = [p.latitude, p.longitude];
        state.lfMap.setView(ll, Math.max(state.lfMap.getZoom(), 15), { animate: true });
        state.lfPopup.setLatLng(ll).setContent(buildInfoWindowHtml(p, idx, needFetch)).openOn(state.lfMap);
      }
    } else if (state.mlMap && state.mlPopup) {
      const lngLat = [p.longitude, p.latitude];
      state.mlMap.easeTo({ center: lngLat, zoom: Math.max(state.mlMap.getZoom(), 15), duration: 300 });
      state.mlPopup.setLngLat(lngLat).setHTML(buildInfoWindowHtml(p, idx, needFetch)).addTo(state.mlMap);
    }

    if (needFetch) {
      await resolveGeocodeBatch([{ latitude: p.latitude, longitude: p.longitude, geohash: p.geohash }]);
      const updatedHtml = buildInfoWindowHtml(state.points[idx], idx, false);
      if (state.mapEngine === "google" && state.gInfoWindow) {
        state.gInfoWindow.setContent(updatedHtml);
      } else if (isLeafletMode() && state.lfPopup) {
        state.lfPopup.setContent(updatedHtml);
      } else if (state.mlPopup && state.mlPopup.isOpen()) {
        state.mlPopup.setHTML(updatedHtml);
      }
    }
  }

  // =========================================================================
  // DEVICES, HISTORY, LAZY GEOCODE, TABLE & REPLAY
  // =========================================================================
  async function loadDevices() {
    try {
      const q = $("device-search").value.trim();
      const params = new URLSearchParams({ limit: "200" });
      if (q) params.set("search", q);
      const data = await apiFetch(`/api/v1/devices?${params.toString()}`);
      state.devices = data.devices || [];
      renderDeviceList();
    } catch (err) {
      if (err.message !== "Unauthorized") setToast(`Lỗi tải thiết bị: ${err.message}`);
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
            <div class="device-meta"><span>🕒 ${escapeHtml(fmtTime(d.last_seen_at))}</span></div>
            <div class="device-meta">
              <span>📍 ${escapeHtml(coords)}</span>
              ${speed ? `<span>${speed}</span>` : ""}
              ${battery ? `<span>${battery}</span>` : ""}
            </div>
          </div>`;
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

  async function loadHistory() {
    if (!state.selectedDeviceId) return;
    stopReplay();

    const fromVal = $("filter-from").value;
    const toVal = $("filter-to").value;
    const params = new URLSearchParams({ device_id: state.selectedDeviceId, limit: "5000" });
    if (fromVal) params.set("from", new Date(fromVal).toISOString());
    if (toVal) params.set("to", new Date(toVal).toISOString());

    setToast("Đang tải lịch sử lộ trình...");
    try {
      const data = await apiFetch(`/api/v1/locations?${params.toString()}`);
      state.points = data.points || [];
      state.stayPoints = data.stay_points || [];
      if (state.config) {
        state.config.daily_geocode_used = data.daily_geocode_used;
        state.config.daily_geocode_limit = data.daily_geocode_limit;
      }
      updateBadges(data.daily_geocode_used, data.daily_geocode_limit);

      renderSummary();
      renderHistoryTable();
      renderMapTrack();
      setupReplayControls();

      $("btn-resolve-all").disabled = state.points.length === 0;
      setToast(`Đã tải ${state.points.length} điểm lịch sử.`);
      autoResolveKeyPoints();
    } catch (err) {
      if (err.message !== "Unauthorized") setToast(`Lỗi tải lịch sử: ${err.message}`);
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

  async function autoResolveKeyPoints() {
    if (state.points.length === 0) return;
    const candidates = [];
    const first = state.points[0];
    const last = state.points[state.points.length - 1];
    if (!first.address) candidates.push(first);
    if (!last.address) candidates.push(last);
    state.stayPoints.forEach((sp) => { if (!sp.address) candidates.push(sp); });
    if (candidates.length === 0) return;

    await resolveGeocodeBatch(
      candidates.slice(0, 15).map((c) => ({ latitude: c.latitude, longitude: c.longitude, geohash: c.geohash }))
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
      if (state.config) {
        state.config.daily_geocode_used = data.daily_geocode_used;
        state.config.daily_geocode_limit = data.daily_geocode_limit;
      }
      updateBadges(data.daily_geocode_used, data.daily_geocode_limit, data.provider);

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

      state.points.forEach((p) => { if (addrByGh.has(p.geohash)) p.address = addrByGh.get(p.geohash); });
      state.stayPoints.forEach((sp) => { if (addrByGh.has(sp.geohash)) sp.address = addrByGh.get(sp.geohash); });

      renderHistoryTable();
      if (quotaHit) setToast(`Đã chạm trần Geocode ngày (${data.daily_geocode_used}/${data.daily_geocode_limit}).`);
      else setToast(`Geocode xong: ${cacheHits} cache hit, ${apiCalls} API call.`);
    } catch (err) {
      setToast(`Lỗi tra địa chỉ: ${err.message}`);
    }
  }

  function renderHistoryTable() {
    const tbody = $("history-tbody");
    $("table-count").textContent = String(state.points.length);

    if (state.points.length === 0) {
      tbody.innerHTML = `<tr><td colspan="7" class="empty-cell">Không có điểm vị trí nào trong khoảng thời gian này.</td></tr>`;
      return;
    }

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
        </tr>`);
    }

    tbody.innerHTML = rowsHtml.join("");
    tbody.querySelectorAll("tr[data-idx]").forEach((tr) => {
      tr.addEventListener("click", () => focusPoint(Number(tr.dataset.idx)));
    });
  }

  function highlightSelectedRow() {
    $("history-tbody").querySelectorAll("tr[data-idx]").forEach((tr) => {
      tr.classList.toggle("selected", Number(tr.dataset.idx) === state.selectedRowIdx);
    });
  }

  function setupReplayControls() {
    const bar = $("replay-bar");
    if (state.points.length < 2) { bar.classList.add("hidden"); return; }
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
    if (!p) return;

    if (state.mapEngine === "google") {
      if (!state.gMap || !window.google?.maps) return;
      const pos = { lat: p.latitude, lng: p.longitude };
      if (!state.gReplayMarker) {
        state.gReplayMarker = new google.maps.Marker({
          position: pos,
          map: state.gMap,
          zIndex: 50,
          icon: { path: google.maps.SymbolPath.CIRCLE, scale: 10, fillColor: "#a855f7", fillOpacity: 1, strokeColor: "#fff", strokeWeight: 3 },
        });
      } else state.gReplayMarker.setPosition(pos);
      state.gMap.panTo(pos);
    } else if (isLeafletMode()) {
      if (!state.lfMap) return;
      const ll = [p.latitude, p.longitude];
      if (!state.lfReplayMarker) {
        const icon = window.L.divIcon({
          className: "leaflet-div-icon-clean",
          html: `<div class="ml-replay-pin"></div>`,
          iconSize: [20, 20],
          iconAnchor: [10, 10],
        });
        state.lfReplayMarker = window.L.marker(ll, { icon, zIndexOffset: 500 }).addTo(state.lfMap);
      } else state.lfReplayMarker.setLatLng(ll);
      state.lfMap.panTo(ll, { animate: true, duration: 0.15 });
    } else if (state.mlMap) {
      const lngLat = [p.longitude, p.latitude];
      if (!state.mlReplayMarker) {
        const el = document.createElement("div");
        el.className = "ml-replay-pin";
        state.mlReplayMarker = new window.maplibregl.Marker({ element: el }).setLngLat(lngLat).addTo(state.mlMap);
      } else state.mlReplayMarker.setLngLat(lngLat);
      state.mlMap.panTo(lngLat, { duration: 150 });
    }
  }

  function stopReplay() {
    if (state.replayTimer) { clearInterval(state.replayTimer); state.replayTimer = null; }
    $("btn-replay-toggle").textContent = "▶ Phát lại";
  }

  function toggleReplay() {
    if (state.replayTimer) { stopReplay(); return; }
    if (state.points.length < 2) return;
    if (state.replayIndex >= state.points.length - 1) state.replayIndex = 0;

    $("btn-replay-toggle").textContent = "⏸ Tạm dừng";
    const intervalMs = Number($("replay-speed").value) || 180;
    moveReplayMarker(state.replayIndex);
    state.replayTimer = setInterval(() => {
      if (state.replayIndex >= state.points.length - 1) { stopReplay(); return; }
      moveReplayMarker(state.replayIndex + 1);
    }, intervalMs);
  }

  // =========================================================================
  // BOOTSTRAP & EVENTS
  // =========================================================================
  async function bootstrap() {
    applyPresetHours(24);
    try {
      const resp = await fetch("/api/v1/admin/config", { credentials: "same-origin" });
      state.config = await resp.json();
      updateBadges(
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
    } catch (err) {
      setToast(`Không kết nối được server: ${err.message}`);
      return;
    }

    // Load devices & init map independently so a map issue never blocks data loading
    activateMapEngine();
    await loadDevices();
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

    $("map-engine-select").addEventListener("change", (e) => {
      state.mapEngine = e.target.value;
      localStorage.setItem(LS_MAP_ENGINE, state.mapEngine);
      stopReplay();
      activateMapEngine();
    });

    $("btn-use-selfhosted").addEventListener("click", () => {
      state.mapEngine = HAS_WEBGL ? "selfhosted-light" : "leaflet-light";
      localStorage.setItem(LS_MAP_ENGINE, state.mapEngine);
      activateMapEngine();
    });

    const openSettings = () => {
      $("input-maps-key").value = localStorage.getItem(LS_MAPS_KEY) || "";
      $("settings-overlay").classList.remove("hidden");
    };
    $("btn-settings").addEventListener("click", openSettings);
    $("btn-open-settings-inline").addEventListener("click", openSettings);
    $("btn-close-settings").addEventListener("click", () => $("settings-overlay").classList.add("hidden"));
    $("btn-save-maps-key").addEventListener("click", () => {
      const key = $("input-maps-key").value.trim();
      if (key) localStorage.setItem(LS_MAPS_KEY, key);
      $("settings-overlay").classList.add("hidden");
      state.gMap = null;
      state.gMapsLoaded = false;
      state.mapEngine = "google";
      localStorage.setItem(LS_MAP_ENGINE, "google");
      activateMapEngine();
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
      if (state.autoRefreshTimer) { clearInterval(state.autoRefreshTimer); state.autoRefreshTimer = null; }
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
      if (state.replayTimer) { stopReplay(); toggleReplay(); }
    });
  }

  bindEvents();
  bootstrap();
})();
