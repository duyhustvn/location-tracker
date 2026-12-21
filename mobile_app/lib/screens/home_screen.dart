import 'dart:async';
import 'dart:io';

import 'package:file_picker/file_picker.dart';
import 'package:flutter/material.dart';
import 'package:geolocator/geolocator.dart';
import 'package:permission_handler/permission_handler.dart';

import '../models/tracker_models.dart';
import '../services/api_client.dart';
import '../services/background_tracker.dart';
import '../services/config_service.dart';
import '../services/database_service.dart';

class HomeScreen extends StatefulWidget {
  const HomeScreen({super.key});

  @override
  State<HomeScreen> createState() => _HomeScreenState();
}

class _HomeScreenState extends State<HomeScreen> {
  final _formKey = GlobalKey<FormState>();
  final _hostCtrl = TextEditingController();
  final _portCtrl = TextEditingController();
  final _intervalCtrl = TextEditingController();
  final _deviceIdCtrl = TextEditingController();
  final _deviceNameCtrl = TextEditingController();
  final _tokenCtrl = TextEditingController();
  final _caPemCtrl = TextEditingController();

  bool _isRunning = false;
  bool _isBusy = false;
  int _pendingCount = 0;
  String _lastSyncText = 'Chưa chạy';
  double? _lastLat;
  double? _lastLng;
  StreamSubscription<Map<String, dynamic>?>? _statusSub;

  @override
  void initState() {
    super.initState();
    _loadInitialState();
    _statusSub = BackgroundTracker.statusStream.listen((event) {
      if (event == null || !mounted) return;
      setState(() {
        _isRunning = event['running'] == true;
        _pendingCount = (event['pendingCount'] as num?)?.toInt() ?? _pendingCount;
        _lastSyncText = event['lastSync'] as String? ?? _lastSyncText;
        _lastLat = (event['lastLat'] as num?)?.toDouble() ?? _lastLat;
        _lastLng = (event['lastLng'] as num?)?.toDouble() ?? _lastLng;
      });
    });
  }

  @override
  void dispose() {
    _statusSub?.cancel();
    _hostCtrl.dispose();
    _portCtrl.dispose();
    _intervalCtrl.dispose();
    _deviceIdCtrl.dispose();
    _deviceNameCtrl.dispose();
    _tokenCtrl.dispose();
    _caPemCtrl.dispose();
    super.dispose();
  }

  Future<void> _loadInitialState() async {
    final cfg = await ConfigService.load();
    final running = await BackgroundTracker.isRunning();
    final pending = await DatabaseService.instance.getPendingCount();

    if (!mounted) return;
    setState(() {
      _hostCtrl.text = cfg.serverHost;
      _portCtrl.text = cfg.serverPort.toString();
      _intervalCtrl.text = cfg.intervalSeconds.toString();
      _deviceIdCtrl.text = cfg.deviceId;
      _deviceNameCtrl.text = cfg.deviceName;
      _tokenCtrl.text = cfg.apiToken;
      _caPemCtrl.text = cfg.customCaPem;
      _isRunning = running;
      _pendingCount = pending;
      _lastSyncText = running ? 'Đang hoạt động nền' : 'Đã dừng';
    });
  }

  TrackerConfig _readConfigFromForm() {
    return TrackerConfig(
      serverHost: _hostCtrl.text.trim(),
      serverPort: int.tryParse(_portCtrl.text.trim()) ?? 8443,
      intervalSeconds: int.tryParse(_intervalCtrl.text.trim()) ?? 60,
      deviceId: _deviceIdCtrl.text.trim(),
      deviceName: _deviceNameCtrl.text.trim(),
      apiToken: _tokenCtrl.text.trim(),
      customCaPem: _caPemCtrl.text.trim(),
    );
  }

  Future<bool> _saveConfig() async {
    final cfg = _readConfigFromForm();
    final err = cfg.validate();
    if (err != null) {
      _showSnack(err, isError: true);
      return false;
    }
    await ConfigService.save(cfg);
    if (_isRunning) {
      BackgroundTracker.notifyConfigUpdated();
    }
    return true;
  }

  Future<void> _pickCaFile() async {
    try {
      final result = await FilePicker.pickFiles(
        type: FileType.custom,
        allowedExtensions: ['pem', 'crt', 'cer'],
      );
      if (result == null ||
          result.files.isEmpty ||
          result.files.first.path == null) {
        return;
      }
      final content = await File(result.files.first.path!).readAsString();
      if (!content.contains('BEGIN CERTIFICATE')) {
        _showSnack('File không phải chứng chỉ PEM hợp lệ.', isError: true);
        return;
      }
      setState(() => _caPemCtrl.text = content.trim());
      await _saveConfig();
      _showSnack('Đã import chứng chỉ Root CA thành công!');
    } catch (e) {
      _showSnack('Lỗi đọc file chứng chỉ: $e', isError: true);
    }
  }

  Future<void> _testConnection() async {
    if (!await _saveConfig()) return;
    setState(() => _isBusy = true);
    try {
      final res = await HttpsApiClient.testHealth(_readConfigFromForm());
      _showSnack(res.message, isError: !res.ok);
    } finally {
      if (mounted) setState(() => _isBusy = false);
    }
  }

  Future<bool> _ensurePermissions() async {
    final serviceEnabled = await Geolocator.isLocationServiceEnabled();
    if (!serviceEnabled) {
      _showSnack('Vui lòng bật GPS (Location Service) trên thiết bị.', isError: true);
      return false;
    }

    var locPerm = await Geolocator.checkPermission();
    if (locPerm == LocationPermission.denied) {
      locPerm = await Geolocator.requestPermission();
    }
    if (locPerm == LocationPermission.denied ||
        locPerm == LocationPermission.deniedForever) {
      _showSnack('Cần cấp quyền Vị trí để theo dõi.', isError: true);
      return false;
    }

    // Request "Always" background location permission
    if (locPerm == LocationPermission.whileInUse) {
      final bgStatus = await Permission.locationAlways.request();
      if (!bgStatus.isGranted) {
        _showSnack(
          'Khuyến nghị chọn "Luôn cho phép" (Always) để lấy vị trí khi tắt màn hình.',
        );
      }
    }

    if (Platform.isAndroid) {
      await Permission.notification.request();
    }
    return true;
  }

  Future<void> _toggleTracking() async {
    if (_isRunning) {
      setState(() => _isBusy = true);
      try {
        await BackgroundTracker.stop();
        final pending = await DatabaseService.instance.getPendingCount();
        if (!mounted) return;
        setState(() {
          _isRunning = false;
          _pendingCount = pending;
          _lastSyncText = 'Đã dừng';
        });
      } finally {
        if (mounted) setState(() => _isBusy = false);
      }
      return;
    }

    if (!await _saveConfig()) return;
    if (!await _ensurePermissions()) return;

    setState(() => _isBusy = true);
    try {
      await BackgroundTracker.start();
      if (!mounted) return;
      setState(() {
        _isRunning = true;
        _lastSyncText = 'Đang chạy nền...';
      });
      _showSnack('Đã bắt đầu theo dõi vị trí định kỳ (HTTPS).');
    } finally {
      if (mounted) setState(() => _isBusy = false);
    }
  }

  Future<void> _requestBatteryExemption() async {
    if (!Platform.isAndroid) return;
    final status = await Permission.ignoreBatteryOptimizations.request();
    if (status.isGranted) {
      _showSnack('Đã tắt tối ưu hóa pin cho ứng dụng.');
    } else {
      _showSnack('Bạn có thể tắt tối ưu hóa pin trong Cài đặt Android để chạy nền ổn định hơn.');
    }
  }

  void _showSnack(String msg, {bool isError = false}) {
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(msg),
        backgroundColor: isError ? Colors.red.shade700 : Colors.teal.shade700,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return SafeArea(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(16),
        child: Form(
          key: _formKey,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              // Live Status Card
              Card(
                elevation: 2,
                child: Padding(
                  padding: const EdgeInsets.all(16),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Row(
                        children: [
                          Icon(
                            _isRunning ? Icons.gps_fixed : Icons.gps_off,
                            color: _isRunning ? Colors.green : Colors.grey,
                          ),
                          const SizedBox(width: 8),
                          Expanded(
                            child: Text(
                              _isRunning ? 'ĐANG CHẠY NỀN (HTTPS)' : 'ĐÃ DỪNG',
                              style: theme.textTheme.titleMedium?.copyWith(
                                fontWeight: FontWeight.bold,
                                color: _isRunning ? Colors.green.shade700 : null,
                              ),
                            ),
                          ),
                          Chip(
                            label: Text('Hàng đợi: $_pendingCount'),
                            backgroundColor: _pendingCount > 0
                                ? Colors.amber.shade100
                                : Colors.green.shade50,
                          ),
                        ],
                      ),
                      const SizedBox(height: 8),
                      Text('Trạng thái: $_lastSyncText'),
                      if (_lastLat != null && _lastLng != null)
                        Text(
                          'Vị trí gần nhất: ${_lastLat!.toStringAsFixed(6)}, ${_lastLng!.toStringAsFixed(6)}',
                          style: const TextStyle(fontFamily: 'monospace'),
                        ),
                      const SizedBox(height: 12),
                      Row(
                        children: [
                          Expanded(
                            child: FilledButton.icon(
                              onPressed: _isBusy ? null : _toggleTracking,
                              style: FilledButton.styleFrom(
                                backgroundColor: _isRunning
                                    ? Colors.red.shade600
                                    : Colors.blue.shade700,
                                padding: const EdgeInsets.symmetric(vertical: 12),
                              ),
                              icon: Icon(_isRunning ? Icons.stop : Icons.play_arrow),
                              label: Text(
                                _isRunning ? 'Dừng theo dõi' : 'Bắt đầu theo dõi',
                              ),
                            ),
                          ),
                          const SizedBox(width: 8),
                          OutlinedButton.icon(
                            onPressed: _isBusy ? null : _testConnection,
                            icon: const Icon(Icons.https),
                            label: const Text('Test HTTPS'),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: 16),

              // Server Config Card
              Text(
                'Cấu hình máy chủ (HTTPS Only)',
                style: theme.textTheme.titleSmall?.copyWith(fontWeight: FontWeight.bold),
              ),
              const SizedBox(height: 8),
              Row(
                children: [
                  Expanded(
                    flex: 3,
                    child: TextFormField(
                      controller: _hostCtrl,
                      decoration: const InputDecoration(
                        labelText: 'Địa chỉ IP / Hostname',
                        prefixText: 'https://',
                        hintText: '192.168.1.50',
                        border: OutlineInputBorder(),
                      ),
                      keyboardType: TextInputType.url,
                    ),
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    flex: 1,
                    child: TextFormField(
                      controller: _portCtrl,
                      decoration: const InputDecoration(
                        labelText: 'Port',
                        border: OutlineInputBorder(),
                      ),
                      keyboardType: TextInputType.number,
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              TextFormField(
                controller: _intervalCtrl,
                decoration: const InputDecoration(
                  labelText: 'Chu kỳ gửi vị trí — Interval (giây, tối thiểu 10s)',
                  helperText: 'Tự động thêm ±5% jitter để phân tán tải server.',
                  border: OutlineInputBorder(),
                  prefixIcon: Icon(Icons.timer_outlined),
                ),
                keyboardType: TextInputType.number,
              ),
              const SizedBox(height: 12),
              Row(
                children: [
                  Expanded(
                    child: TextFormField(
                      controller: _deviceIdCtrl,
                      decoration: const InputDecoration(
                        labelText: 'Device ID',
                        border: OutlineInputBorder(),
                      ),
                    ),
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: TextFormField(
                      controller: _deviceNameCtrl,
                      decoration: const InputDecoration(
                        labelText: 'Tên thiết bị',
                        border: OutlineInputBorder(),
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              TextFormField(
                controller: _tokenCtrl,
                obscureText: true,
                decoration: const InputDecoration(
                  labelText: 'Bearer API Token (DEVICE_API_TOKEN)',
                  border: OutlineInputBorder(),
                  prefixIcon: Icon(Icons.key_outlined),
                ),
              ),
              const SizedBox(height: 16),

              // Custom Root CA PEM Section
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Text(
                    'Chứng chỉ Root CA (ca.pem cho IP nội bộ)',
                    style: theme.textTheme.titleSmall?.copyWith(fontWeight: FontWeight.bold),
                  ),
                  TextButton.icon(
                    onPressed: _pickCaFile,
                    icon: const Icon(Icons.upload_file, size: 18),
                    label: const Text('Import file'),
                  ),
                ],
              ),
              TextFormField(
                controller: _caPemCtrl,
                maxLines: 4,
                style: const TextStyle(fontFamily: 'monospace', fontSize: 11),
                decoration: const InputDecoration(
                  hintText: '-----BEGIN CERTIFICATE-----\n...\n-----END CERTIFICATE-----',
                  helperText: 'Để trống nếu server dùng chứng chỉ SSL chuẩn (Let\'s Encrypt/CA công cộng).',
                  border: OutlineInputBorder(),
                ),
              ),
              const SizedBox(height: 16),

              Row(
                children: [
                  Expanded(
                    child: FilledButton.tonalIcon(
                      onPressed: () async {
                        if (await _saveConfig()) {
                          _showSnack('Đã lưu cấu hình.');
                        }
                      },
                      icon: const Icon(Icons.save_outlined),
                      label: const Text('Lưu cấu hình'),
                    ),
                  ),
                  if (Platform.isAndroid) ...[
                    const SizedBox(width: 8),
                    Expanded(
                      child: OutlinedButton.icon(
                        onPressed: _requestBatteryExemption,
                        icon: const Icon(Icons.battery_saver_outlined),
                        label: const Text('Tắt tối ưu pin'),
                      ),
                    ),
                  ],
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }
}
