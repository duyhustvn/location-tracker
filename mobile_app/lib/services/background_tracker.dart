import 'dart:async';
import 'dart:io';
import 'dart:math';
import 'dart:ui';

import 'package:battery_plus/battery_plus.dart';
import 'package:connectivity_plus/connectivity_plus.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_background_service/flutter_background_service.dart';
import 'package:flutter_local_notifications/flutter_local_notifications.dart';
import 'package:geolocator/geolocator.dart';

import '../models/tracker_models.dart';
import 'api_client.dart';
import 'config_service.dart';
import 'database_service.dart';

const String kNotificationChannelId = 'location_tracker_channel';
const int kNotificationId = 8801;

class BackgroundTracker {
  static Future<void> initialize() async {
    final service = FlutterBackgroundService();

    if (Platform.isAndroid) {
      const channel = AndroidNotificationChannel(
        kNotificationChannelId,
        'Location Tracker Service',
        description: 'Ghi nhận và gửi vị trí định kỳ qua HTTPS',
        importance: Importance.low,
      );
      final notifications = FlutterLocalNotificationsPlugin();
      await notifications
          .resolvePlatformSpecificImplementation<
              AndroidFlutterLocalNotificationsPlugin>()
          ?.createNotificationChannel(channel);
    }

    await service.configure(
      androidConfiguration: AndroidConfiguration(
        onStart: onBackgroundServiceStart,
        autoStart: false,
        isForegroundMode: true,
        notificationChannelId: kNotificationChannelId,
        initialNotificationTitle: 'Location Tracker đang chạy',
        initialNotificationContent: 'Đang chờ lấy vị trí GPS...',
        foregroundServiceNotificationId: kNotificationId,
        foregroundServiceTypes: [AndroidForegroundType.location],
      ),
      iosConfiguration: IosConfiguration(
        autoStart: false,
        onForeground: onBackgroundServiceStart,
        onBackground: onIosBackground,
      ),
    );
  }

  static Future<bool> isRunning() async {
    return FlutterBackgroundService().isRunning();
  }

  static Future<void> start() async {
    final service = FlutterBackgroundService();
    if (!await service.isRunning()) {
      await service.startService();
    }
  }

  static Future<void> stop() async {
    final service = FlutterBackgroundService();
    if (await service.isRunning()) {
      service.invoke('stopService');
    }
  }

  static void notifyConfigUpdated() {
    FlutterBackgroundService().invoke('reloadConfig');
  }

  static void triggerSyncNow() {
    FlutterBackgroundService().invoke('syncNow');
  }

  static Stream<Map<String, dynamic>?> get statusStream =>
      FlutterBackgroundService().on('statusUpdate');

  /// Computes interval with ±5% random jitter to prevent thundering-herd spikes at 1M+ users.
  static Duration computeJitteredDelay(int baseIntervalSeconds, [Random? rng]) {
    final random = rng ?? Random();
    final baseMs = baseIntervalSeconds.clamp(10, 86400) * 1000;
    final jitterRange = (baseMs * 0.05).round();
    final offset = jitterRange > 0
        ? random.nextInt(jitterRange * 2 + 1) - jitterRange
        : 0;
    return Duration(milliseconds: (baseMs + offset).clamp(5000, 86400000));
  }
}

@pragma('vm:entry-point')
Future<bool> onIosBackground(ServiceInstance service) async {
  WidgetsFlutterBinding.ensureInitialized();
  DartPluginRegistrant.ensureInitialized();
  return true;
}

@pragma('vm:entry-point')
Future<void> onBackgroundServiceStart(ServiceInstance service) async {
  WidgetsFlutterBinding.ensureInitialized();
  DartPluginRegistrant.ensureInitialized();

  final db = DatabaseService.instance;
  final battery = Battery();
  final random = Random();

  TrackerConfig config = await ConfigService.load(forceReload: true);
  Timer? androidTimer;
  StreamSubscription<Position>? iosPositionSub;
  StreamSubscription<List<ConnectivityResult>>? connectivitySub;
  bool isFlushing = false;
  DateTime? lastIosCapturedAt;
  String lastSyncSummary = 'Đang khởi động...';
  double? lastLat;
  double? lastLng;

  Future<void> emitStatus() async {
    final pending = await db.getPendingCount();
    service.invoke('statusUpdate', {
      'running': true,
      'pendingCount': pending,
      'lastSync': lastSyncSummary,
      'lastLat': lastLat,
      'lastLng': lastLng,
      'updatedAt': DateTime.now().toUtc().toIso8601String(),
    });

    if (service is AndroidServiceInstance) {
      if (await service.isForegroundService()) {
        final coordText = (lastLat != null && lastLng != null)
            ? '${lastLat!.toStringAsFixed(5)}, ${lastLng!.toStringAsFixed(5)}'
            : 'Chờ GPS';
        await service.setForegroundNotificationInfo(
          title: 'Location Tracker (${config.intervalSeconds}s)',
          content: '$coordText · Chờ gửi: $pending · $lastSyncSummary',
        );
      }
    }
  }

  Future<bool> hasNetwork() async {
    final results = await Connectivity().checkConnectivity();
    return results.any((r) => r != ConnectivityResult.none);
  }

  Future<void> flushOfflineQueue() async {
    if (isFlushing) return;
    isFlushing = true;
    try {
      config = await ConfigService.load(forceReload: true);
      if (!await hasNetwork()) {
        lastSyncSummary = 'Offline — đã lưu vào hàng đợi';
        await emitStatus();
        return;
      }

      // Drain pending locations in batches of 50
      while (true) {
        final batch = await db.getPendingBatch(limit: 50);
        if (batch.isEmpty) break;

        final result = await HttpsApiClient.sendBatch(config, batch);
        final lastPt = batch.last;

        if (result.ok) {
          final ids = batch.map((e) => e.id).whereType<int>().toList();
          await db.deletePendingByIds(ids);
          lastSyncSummary = 'Gửi OK (${batch.length} điểm)';
          await db.addSyncLog(
            SyncLogEntry(
              createdAt: DateTime.now().toUtc(),
              status: 'SENT',
              pointCount: batch.length,
              latitude: lastPt.latitude,
              longitude: lastPt.longitude,
              httpStatus: result.statusCode,
              message: result.message,
            ),
          );
        } else {
          lastSyncSummary = 'Lỗi gửi — giữ trong hàng đợi';
          await db.addSyncLog(
            SyncLogEntry(
              createdAt: DateTime.now().toUtc(),
              status: 'FAILED',
              pointCount: batch.length,
              latitude: lastPt.latitude,
              longitude: lastPt.longitude,
              httpStatus: result.statusCode,
              message: result.message,
            ),
          );
          break;
        }
      }
    } catch (e) {
      lastSyncSummary = 'Lỗi đồng bộ: $e';
    } finally {
      isFlushing = false;
      await emitStatus();
    }
  }

  Future<void> recordPosition(Position pos) async {
    int batteryLevel = -1;
    try {
      batteryLevel = await battery.batteryLevel;
    } catch (_) {}

    final point = LocationPoint(
      latitude: pos.latitude,
      longitude: pos.longitude,
      accuracy: pos.accuracy,
      altitude: pos.altitude,
      speed: pos.speed < 0 ? 0 : pos.speed,
      heading: pos.heading < 0 ? 0 : pos.heading,
      batteryLevel: batteryLevel,
      recordedAt: pos.timestamp.toUtc(),
    );

    lastLat = point.latitude;
    lastLng = point.longitude;

    await db.enqueueLocation(point);

    if (!await hasNetwork()) {
      await db.addSyncLog(
        SyncLogEntry(
          createdAt: DateTime.now().toUtc(),
          status: 'QUEUED',
          pointCount: 1,
          latitude: point.latitude,
          longitude: point.longitude,
          message: 'Không có mạng — lưu vào hàng đợi SQLite',
        ),
      );
      lastSyncSummary = 'Offline — đã lưu hàng đợi';
      await emitStatus();
      return;
    }

    await flushOfflineQueue();
  }

  Future<void> captureOnceAndroid() async {
    try {
      final pos = await Geolocator.getCurrentPosition(
        locationSettings: AndroidSettings(
          accuracy: LocationAccuracy.high,
          timeLimit: const Duration(seconds: 20),
        ),
      );
      await recordPosition(pos);
    } catch (e) {
      lastSyncSummary = 'Lỗi lấy GPS: $e';
      await db.addSyncLog(
        SyncLogEntry(
          createdAt: DateTime.now().toUtc(),
          status: 'FAILED',
          pointCount: 0,
          message: 'Không lấy được vị trí GPS: $e',
        ),
      );
      await emitStatus();
    }
  }

  void scheduleNextAndroidTick() {
    androidTimer?.cancel();
    final delay = BackgroundTracker.computeJitteredDelay(
      config.intervalSeconds,
      random,
    );
    androidTimer = Timer(delay, () async {
      config = await ConfigService.load(forceReload: true);
      await captureOnceAndroid();
      scheduleNextAndroidTick();
    });
  }

  void startIosLocationStream() {
    iosPositionSub?.cancel();
    final appleSettings = AppleSettings(
      accuracy: LocationAccuracy.high,
      activityType: ActivityType.other,
      distanceFilter: 0,
      pauseLocationUpdatesAutomatically: false,
      allowBackgroundLocationUpdates: true,
      showBackgroundLocationIndicator: true,
    );

    iosPositionSub = Geolocator.getPositionStream(
      locationSettings: appleSettings,
    ).listen(
      (pos) async {
        final now = DateTime.now().toUtc();
        if (lastIosCapturedAt == null ||
            now.difference(lastIosCapturedAt!).inSeconds >=
                config.intervalSeconds) {
          lastIosCapturedAt = now;
          await recordPosition(pos);
        }
      },
      onError: (Object err) async {
        lastSyncSummary = 'Lỗi iOS GPS: $err';
        await emitStatus();
      },
    );
  }

  // Auto-flush offline queue when connectivity returns
  connectivitySub = Connectivity().onConnectivityChanged.listen((results) {
    if (results.any((r) => r != ConnectivityResult.none)) {
      flushOfflineQueue();
    }
  });

  service.on('reloadConfig').listen((_) async {
    config = await ConfigService.load(forceReload: true);
    if (Platform.isAndroid) {
      scheduleNextAndroidTick();
    }
    await emitStatus();
  });

  service.on('syncNow').listen((_) async {
    await flushOfflineQueue();
  });

  service.on('stopService').listen((_) async {
    androidTimer?.cancel();
    await iosPositionSub?.cancel();
    await connectivitySub?.cancel();
    await service.stopSelf();
  });

  // Start platform-specific background capture
  if (Platform.isIOS) {
    startIosLocationStream();
  } else {
    await captureOnceAndroid();
    scheduleNextAndroidTick();
  }
}
