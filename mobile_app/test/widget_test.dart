import 'dart:convert';
import 'dart:math';

import 'package:flutter_test/flutter_test.dart';
import 'package:location_tracker/models/tracker_models.dart';
import 'package:location_tracker/services/background_tracker.dart';

void main() {
  group('TrackerConfig HTTPS-only validation', () {
    test('rejects cleartext http:// URLs', () {
      const cfg = TrackerConfig(
        serverHost: 'http://192.168.1.50',
        serverPort: 8443,
        intervalSeconds: 30,
        deviceId: 'dev-1',
        deviceName: 'Test Phone',
        apiToken: 'tok',
        customCaPem: '',
      );
      expect(cfg.validate(), isNotNull);
      expect(() => cfg.buildHttpsUri('/api/v1/health'), throwsFormatException);
    });

    test('builds strict https URI for raw IPv4 host', () {
      const cfg = TrackerConfig(
        serverHost: '192.168.1.50',
        serverPort: 8443,
        intervalSeconds: 60,
        deviceId: 'dev-1',
        deviceName: 'Test Phone',
        apiToken: 'tok',
        customCaPem: '',
      );
      expect(cfg.validate(), isNull);
      final uri = cfg.buildHttpsUri('/api/v1/locations/batch');
      expect(uri.scheme, 'https');
      expect(uri.host, '192.168.1.50');
      expect(uri.port, 8443);
      expect(uri.path, '/api/v1/locations/batch');
    });

    test('rejects interval below 10 seconds', () {
      const cfg = TrackerConfig(
        serverHost: '192.168.1.50',
        serverPort: 8443,
        intervalSeconds: 5,
        deviceId: 'dev-1',
        deviceName: 'Test Phone',
        apiToken: '',
        customCaPem: '',
      );
      expect(cfg.validate(), isNotNull);
    });

    test('validates custom CA PEM format when provided', () {
      const invalidCa = TrackerConfig(
        serverHost: '192.168.1.50',
        serverPort: 8443,
        intervalSeconds: 30,
        deviceId: 'dev-1',
        deviceName: 'Test',
        apiToken: '',
        customCaPem: 'not-a-cert',
      );
      expect(invalidCa.validate(), isNotNull);
    });
  });

  group('LocationPoint serialization & jitter', () {
    test('encodes batch JSON payload matching Rust backend contract', () {
      const cfg = TrackerConfig(
        serverHost: '10.0.2.2',
        serverPort: 8443,
        intervalSeconds: 60,
        deviceId: 'android-abc',
        deviceName: 'Pixel 8',
        apiToken: 'secret',
        customCaPem: '',
      );
      final pt = LocationPoint(
        latitude: 21.028511,
        longitude: 105.854165,
        accuracy: 7.5,
        altitude: 12.0,
        speed: 2.3,
        heading: 90.0,
        batteryLevel: 85,
        recordedAt: DateTime.utc(2026, 12, 9, 6, 0, 0),
      );
      final decoded =
          jsonDecode(LocationPoint.encodeBatchPayload(cfg, [pt]))
              as Map<String, dynamic>;
      expect(decoded['device_id'], 'android-abc');
      expect(decoded['device_name'], 'Pixel 8');
      final points = decoded['points'] as List<dynamic>;
      expect(points.length, 1);
      expect(points.first['latitude'], 21.028511);
      expect(points.first['battery_level'], 85);
    });

    test('jitter stays within ±5% bounds', () {
      final rng = Random(42);
      for (var i = 0; i < 50; i++) {
        final d = BackgroundTracker.computeJitteredDelay(60, rng);
        expect(d.inMilliseconds, inInclusiveRange(57000, 63000));
      }
    });
  });
}
