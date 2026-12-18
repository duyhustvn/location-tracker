import 'dart:io';

import 'package:shared_preferences/shared_preferences.dart';
import 'package:uuid/uuid.dart';

import '../models/tracker_models.dart';

class ConfigService {
  static const _kServerHost = 'lt_server_host';
  static const _kServerPort = 'lt_server_port';
  static const _kIntervalSeconds = 'lt_interval_seconds';
  static const _kDeviceId = 'lt_device_id';
  static const _kDeviceName = 'lt_device_name';
  static const _kApiToken = 'lt_api_token';
  static const _kCustomCaPem = 'lt_custom_ca_pem';

  static Future<TrackerConfig> load({bool forceReload = false}) async {
    final prefs = await SharedPreferences.getInstance();
    if (forceReload) {
      await prefs.reload();
    }

    String deviceId = prefs.getString(_kDeviceId) ?? '';
    if (deviceId.isEmpty) {
      final shortUuid = const Uuid().v4().split('-').first;
      final prefix = Platform.isIOS ? 'ios' : 'android';
      deviceId = '$prefix-$shortUuid';
      await prefs.setString(_kDeviceId, deviceId);
    }

    return TrackerConfig(
      serverHost: prefs.getString(_kServerHost) ?? '10.0.2.2',
      serverPort: prefs.getInt(_kServerPort) ?? 8443,
      intervalSeconds: prefs.getInt(_kIntervalSeconds) ?? 60,
      deviceId: deviceId,
      deviceName: prefs.getString(_kDeviceName) ??
          (Platform.isIOS ? 'iPhone Tracker' : 'Android Tracker'),
      apiToken: prefs.getString(_kApiToken) ?? 'change-me-super-secret-device-token',
      customCaPem: prefs.getString(_kCustomCaPem) ?? '',
    );
  }

  static Future<void> save(TrackerConfig config) async {
    final prefs = await SharedPreferences.getInstance();
    await prefs.setString(_kServerHost, config.serverHost.trim());
    await prefs.setInt(_kServerPort, config.serverPort);
    await prefs.setInt(_kIntervalSeconds, config.intervalSeconds);
    await prefs.setString(_kDeviceId, config.deviceId.trim());
    await prefs.setString(_kDeviceName, config.deviceName.trim());
    await prefs.setString(_kApiToken, config.apiToken.trim());
    await prefs.setString(_kCustomCaPem, config.customCaPem.trim());
  }
}
