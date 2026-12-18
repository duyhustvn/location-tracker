import 'dart:async';

import 'package:flutter/material.dart';

import '../models/tracker_models.dart';
import '../services/api_client.dart';
import '../services/background_tracker.dart';
import '../services/config_service.dart';
import '../services/database_service.dart';

class LogsScreen extends StatefulWidget {
  const LogsScreen({super.key});

  @override
  State<LogsScreen> createState() => _LogsScreenState();
}

class _LogsScreenState extends State<LogsScreen> {
  List<SyncLogEntry> _logs = [];
  int _pendingCount = 0;
  bool _syncing = false;
  StreamSubscription<Map<String, dynamic>?>? _statusSub;

  @override
  void initState() {
    super.initState();
    _refresh();
    _statusSub = BackgroundTracker.statusStream.listen((_) => _refresh());
  }

  @override
  void dispose() {
    _statusSub?.cancel();
    super.dispose();
  }

  Future<void> _refresh() async {
    final logs = await DatabaseService.instance.getRecentLogs();
    final pending = await DatabaseService.instance.getPendingCount();
    if (!mounted) return;
    setState(() {
      _logs = logs;
      _pendingCount = pending;
    });
  }

  Future<void> _syncNow() async {
    setState(() => _syncing = true);
    try {
      if (await BackgroundTracker.isRunning()) {
        BackgroundTracker.triggerSyncNow();
        await Future<void>.delayed(const Duration(seconds: 1));
      } else {
        // Flush directly in foreground if background service is currently stopped
        final db = DatabaseService.instance;
        final cfg = await ConfigService.load(forceReload: true);
        final batch = await db.getPendingBatch(limit: 50);
        if (batch.isNotEmpty) {
          final res = await HttpsApiClient.sendBatch(cfg, batch);
          if (res.ok) {
            await db.deletePendingByIds(
              batch.map((e) => e.id).whereType<int>().toList(),
            );
          }
          await db.addSyncLog(
            SyncLogEntry(
              createdAt: DateTime.now().toUtc(),
              status: res.ok ? 'SENT' : 'FAILED',
              pointCount: batch.length,
              latitude: batch.last.latitude,
              longitude: batch.last.longitude,
              httpStatus: res.statusCode,
              message: res.message,
            ),
          );
        }
      }
      await _refresh();
    } finally {
      if (mounted) setState(() => _syncing = false);
    }
  }

  Future<void> _clearLogs() async {
    await DatabaseService.instance.clearLogs();
    await _refresh();
  }

  Color _statusColor(String status) {
    switch (status) {
      case 'SENT':
        return Colors.green.shade700;
      case 'QUEUED':
        return Colors.orange.shade700;
      default:
        return Colors.red.shade700;
    }
  }

  @override
  Widget build(BuildContext context) {
    return SafeArea(
      child: Column(
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(16, 12, 16, 8),
            child: Row(
              children: [
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        'Hàng đợi offline: $_pendingCount điểm',
                        style: Theme.of(context).textTheme.titleMedium?.copyWith(
                          fontWeight: FontWeight.bold,
                        ),
                      ),
                      const Text(
                        'Tự động gửi bù khi có mạng (HTTPS + Gzip batch)',
                        style: TextStyle(fontSize: 12, color: Colors.grey),
                      ),
                    ],
                  ),
                ),
                FilledButton.icon(
                  onPressed: _syncing || _pendingCount == 0 ? null : _syncNow,
                  icon: const Icon(Icons.sync, size: 18),
                  label: const Text('Gửi bù'),
                ),
                const SizedBox(width: 6),
                IconButton(
                  onPressed: _clearLogs,
                  tooltip: 'Xóa lịch sử log',
                  icon: const Icon(Icons.delete_outline),
                ),
              ],
            ),
          ),
          const Divider(height: 1),
          Expanded(
            child: _logs.isEmpty
                ? const Center(
                    child: Text('Chưa có lịch sử gửi vị trí nào.'),
                  )
                : RefreshIndicator(
                    onRefresh: _refresh,
                    child: ListView.separated(
                      itemCount: _logs.length,
                      separatorBuilder: (_, _) => const Divider(height: 1),
                      itemBuilder: (context, idx) {
                        final log = _logs[idx];
                        final localTime = log.createdAt.toLocal();
                        final timeStr =
                            '${localTime.hour.toString().padLeft(2, '0')}:'
                            '${localTime.minute.toString().padLeft(2, '0')}:'
                            '${localTime.second.toString().padLeft(2, '0')} '
                            '${localTime.day}/${localTime.month}';
                        final coord = (log.latitude != null && log.longitude != null)
                            ? '${log.latitude!.toStringAsFixed(5)}, ${log.longitude!.toStringAsFixed(5)}'
                            : '';

                        return ListTile(
                          dense: true,
                          leading: Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 8,
                              vertical: 4,
                            ),
                            decoration: BoxDecoration(
                              color: _statusColor(log.status).withValues(alpha: 0.14),
                              borderRadius: BorderRadius.circular(6),
                            ),
                            child: Text(
                              log.status,
                              style: TextStyle(
                                color: _statusColor(log.status),
                                fontWeight: FontWeight.bold,
                                fontSize: 11,
                              ),
                            ),
                          ),
                          title: Text(
                            log.message,
                            maxLines: 2,
                            overflow: TextOverflow.ellipsis,
                          ),
                          subtitle: Text(
                            '$timeStr${coord.isNotEmpty ? ' · $coord' : ''}',
                            style: const TextStyle(fontSize: 11),
                          ),
                          trailing: Text(
                            '${log.pointCount} đ',
                            style: const TextStyle(fontWeight: FontWeight.w600),
                          ),
                        );
                      },
                    ),
                  ),
          ),
        ],
      ),
    );
  }
}
