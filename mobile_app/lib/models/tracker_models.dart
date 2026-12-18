import 'dart:convert';

class TrackerConfig {
  final String serverHost;
  final int serverPort;
  final int intervalSeconds;
  final String deviceId;
  final String deviceName;
  final String apiToken;
  final String customCaPem;

  const TrackerConfig({
    required this.serverHost,
    required this.serverPort,
    required this.intervalSeconds,
    required this.deviceId,
    required this.deviceName,
    required this.apiToken,
    required this.customCaPem,
  });

  TrackerConfig copyWith({
    String? serverHost,
    int? serverPort,
    int? intervalSeconds,
    String? deviceId,
    String? deviceName,
    String? apiToken,
    String? customCaPem,
  }) {
    return TrackerConfig(
      serverHost: serverHost ?? this.serverHost,
      serverPort: serverPort ?? this.serverPort,
      intervalSeconds: intervalSeconds ?? this.intervalSeconds,
      deviceId: deviceId ?? this.deviceId,
      deviceName: deviceName ?? this.deviceName,
      apiToken: apiToken ?? this.apiToken,
      customCaPem: customCaPem ?? this.customCaPem,
    );
  }

  /// Validates config and strictly enforces HTTPS-only (rejects http://).
  String? validate() {
    final host = serverHost.trim();
    if (host.isEmpty) {
      return 'Vui lòng nhập địa chỉ IP hoặc hostname của server.';
    }
    if (host.toLowerCase().startsWith('http://')) {
      return 'Không hỗ trợ HTTP không mã hóa! Chỉ nhập IP/hostname (mặc định HTTPS).';
    }
    if (serverPort < 1 || serverPort > 65535) {
      return 'Port phải nằm trong khoảng 1 – 65535.';
    }
    if (intervalSeconds < 10 || intervalSeconds > 86400) {
      return 'Khoảng thời gian (interval) phải từ 10 giây đến 86400 giây.';
    }
    if (deviceId.trim().isEmpty) {
      return 'Device ID không được để trống.';
    }
    final ca = customCaPem.trim();
    if (ca.isNotEmpty && !ca.contains('BEGIN CERTIFICATE')) {
      return 'Chứng chỉ Root CA phải đúng định dạng PEM (-----BEGIN CERTIFICATE-----).';
    }
    return null;
  }

  /// Builds a guaranteed HTTPS URI for the given endpoint path.
  Uri buildHttpsUri(String path) {
    final raw = serverHost.trim();
    if (raw.toLowerCase().startsWith('http://')) {
      throw const FormatException(
        'Cleartext HTTP is strictly prohibited. HTTPS is required.',
      );
    }

    String normalizedHost = raw;
    if (normalizedHost.toLowerCase().startsWith('https://')) {
      normalizedHost = normalizedHost.substring('https://'.length);
    }
    // Strip trailing slashes or path segments if accidentally entered
    final slashIdx = normalizedHost.indexOf('/');
    if (slashIdx != -1) {
      normalizedHost = normalizedHost.substring(0, slashIdx);
    }

    final cleanPath = path.startsWith('/') ? path : '/$path';
    return Uri(
      scheme: 'https',
      host: normalizedHost,
      port: serverPort,
      path: cleanPath,
    );
  }
}

class LocationPoint {
  final int? id;
  final double latitude;
  final double longitude;
  final double accuracy;
  final double altitude;
  final double speed;
  final double heading;
  final int batteryLevel;
  final DateTime recordedAt;

  const LocationPoint({
    this.id,
    required this.latitude,
    required this.longitude,
    this.accuracy = 0.0,
    this.altitude = 0.0,
    this.speed = 0.0,
    this.heading = 0.0,
    this.batteryLevel = -1,
    required this.recordedAt,
  });

  Map<String, dynamic> toApiJson() => {
    'latitude': latitude,
    'longitude': longitude,
    'accuracy': accuracy,
    'altitude': altitude,
    'speed': speed,
    'heading': heading,
    'battery_level': batteryLevel,
    'recorded_at': recordedAt.toUtc().toIso8601String(),
  };

  Map<String, Object?> toDbMap() => {
    'latitude': latitude,
    'longitude': longitude,
    'accuracy': accuracy,
    'altitude': altitude,
    'speed': speed,
    'heading': heading,
    'battery_level': batteryLevel,
    'recorded_at': recordedAt.toUtc().toIso8601String(),
  };

  factory LocationPoint.fromDbMap(Map<String, Object?> map) {
    return LocationPoint(
      id: map['id'] as int?,
      latitude: (map['latitude'] as num).toDouble(),
      longitude: (map['longitude'] as num).toDouble(),
      accuracy: (map['accuracy'] as num?)?.toDouble() ?? 0.0,
      altitude: (map['altitude'] as num?)?.toDouble() ?? 0.0,
      speed: (map['speed'] as num?)?.toDouble() ?? 0.0,
      heading: (map['heading'] as num?)?.toDouble() ?? 0.0,
      batteryLevel: (map['battery_level'] as num?)?.toInt() ?? -1,
      recordedAt: DateTime.parse(map['recorded_at'] as String).toUtc(),
    );
  }

  static String encodeBatchPayload(
    TrackerConfig config,
    List<LocationPoint> points,
  ) {
    return jsonEncode({
      'device_id': config.deviceId.trim(),
      'device_name': config.deviceName.trim(),
      'points': points.map((p) => p.toApiJson()).toList(),
    });
  }
}

class SyncLogEntry {
  final int? id;
  final DateTime createdAt;
  final String status; // SENT | QUEUED | FAILED
  final int pointCount;
  final double? latitude;
  final double? longitude;
  final int? httpStatus;
  final String message;

  const SyncLogEntry({
    this.id,
    required this.createdAt,
    required this.status,
    required this.pointCount,
    this.latitude,
    this.longitude,
    this.httpStatus,
    required this.message,
  });

  Map<String, Object?> toDbMap() => {
    'created_at': createdAt.toUtc().toIso8601String(),
    'status': status,
    'point_count': pointCount,
    'latitude': latitude,
    'longitude': longitude,
    'http_status': httpStatus,
    'message': message,
  };

  factory SyncLogEntry.fromDbMap(Map<String, Object?> map) {
    return SyncLogEntry(
      id: map['id'] as int?,
      createdAt: DateTime.parse(map['created_at'] as String).toUtc(),
      status: map['status'] as String,
      pointCount: (map['point_count'] as num).toInt(),
      latitude: (map['latitude'] as num?)?.toDouble(),
      longitude: (map['longitude'] as num?)?.toDouble(),
      httpStatus: (map['http_status'] as num?)?.toInt(),
      message: map['message'] as String? ?? '',
    );
  }
}
