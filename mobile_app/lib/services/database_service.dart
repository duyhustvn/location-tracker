import 'package:path/path.dart' as p;
import 'package:sqflite/sqflite.dart';

import '../models/tracker_models.dart';

/// Local SQLite storage for the Offline Queue (`pending_locations`) and UI Sync Logs (`sync_logs`).
class DatabaseService {
  DatabaseService._();
  static final DatabaseService instance = DatabaseService._();

  Database? _db;

  Future<Database> get database async {
    if (_db != null && _db!.isOpen) return _db!;
    final dbPath = await getDatabasesPath();
    final fullPath = p.join(dbPath, 'location_tracker_queue.db');
    _db = await openDatabase(
      fullPath,
      version: 1,
      onCreate: (db, version) async {
        await db.execute('''
          CREATE TABLE pending_locations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            latitude REAL NOT NULL,
            longitude REAL NOT NULL,
            accuracy REAL NOT NULL DEFAULT 0,
            altitude REAL NOT NULL DEFAULT 0,
            speed REAL NOT NULL DEFAULT 0,
            heading REAL NOT NULL DEFAULT 0,
            battery_level INTEGER NOT NULL DEFAULT -1,
            recorded_at TEXT NOT NULL
          )
        ''');

        await db.execute('''
          CREATE TABLE sync_logs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            created_at TEXT NOT NULL,
            status TEXT NOT NULL,
            point_count INTEGER NOT NULL DEFAULT 1,
            latitude REAL,
            longitude REAL,
            http_status INTEGER,
            message TEXT NOT NULL
          )
        ''');
      },
    );
    return _db!;
  }

  Future<int> enqueueLocation(LocationPoint point) async {
    final db = await database;
    return db.insert('pending_locations', point.toDbMap());
  }

  Future<List<LocationPoint>> getPendingBatch({int limit = 50}) async {
    final db = await database;
    final rows = await db.query(
      'pending_locations',
      orderBy: 'id ASC',
      limit: limit,
    );
    return rows.map(LocationPoint.fromDbMap).toList();
  }

  Future<void> deletePendingByIds(List<int> ids) async {
    if (ids.isEmpty) return;
    final db = await database;
    final placeholders = List.filled(ids.length, '?').join(',');
    await db.delete(
      'pending_locations',
      where: 'id IN ($placeholders)',
      whereArgs: ids,
    );
  }

  Future<int> getPendingCount() async {
    final db = await database;
    final result = await db.rawQuery(
      'SELECT COUNT(*) AS cnt FROM pending_locations',
    );
    return Sqflite.firstIntValue(result) ?? 0;
  }

  Future<void> addSyncLog(SyncLogEntry entry) async {
    final db = await database;
    await db.insert('sync_logs', entry.toDbMap());
    // Keep only the latest 200 log entries to avoid unbounded local growth
    await db.rawDelete('''
      DELETE FROM sync_logs
      WHERE id NOT IN (
        SELECT id FROM sync_logs ORDER BY id DESC LIMIT 200
      )
    ''');
  }

  Future<List<SyncLogEntry>> getRecentLogs({int limit = 200}) async {
    final db = await database;
    final rows = await db.query(
      'sync_logs',
      orderBy: 'id DESC',
      limit: limit,
    );
    return rows.map(SyncLogEntry.fromDbMap).toList();
  }

  Future<void> clearLogs() async {
    final db = await database;
    await db.delete('sync_logs');
  }
}
